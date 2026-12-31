//! The one async host of a [`broadcast_client::Session`] for every pull input.
//!
//! The session is sans-IO: it names the requests to make and the timers to arm, and the host
//! performs them with `reqwest`/`tokio` and reports the results with the session's own callbacks.
//! [`SessionStep`] is that host, shaped as the per-source half of
//! [`run_ingest_scaffold`](crate::source::driver::run_ingest_scaffold), so cancellation, the read
//! stall clock, route publication and the terminal health mapping stay in one place. What the
//! session emits is fed to an [`EventIngest`], which splits it per programme into the
//! [`SessionEvent`]s the `Trunk` is written from.
//!
//! The session owns the protocol: redirects, cookies, Digest/Bearer auth, resume and request
//! retry. A session that asks to reconnect ends the attempt here, and the route supervisor owns
//! the backoff between attempts.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::Duration;
use url::Url;

use broadcast_client::{
    Action, AttemptFailure, Config, ConnId, Error, Event, LossCause, RequestPhase, Session, Status,
    TransportError,
};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{self, Demand, Stage};
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use broadcast_core::units::NANOS_PER_MICRO;
use futures_util::StreamExt;
use media_plane::ingress::{IngestDriver, IngestSession, SessionEvent};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use transmux::TrackSpec;

use crate::clock::{HostClock, SystemHostClock};
use crate::config::{TlsClientKey, TlsClientSpec};
use crate::error::{ConfigField, MultimuxError, Phase, ProtocolFailure};
use crate::source::driver::{IngestStep, StepOutcome, ts};
use http;
use media_plane::ts_session::ProgramTracker;
use transmux::stitch::Stitcher;

const MESSAGE_QUEUE: usize = 64;

/// The one HTTP client every pull uses: redirects are the session's to follow, and TLS is
/// ring-backed with the platform trust roots (reqwest's own default, minus the aws-lc-rs provider).
pub(crate) fn http_client() -> Result<reqwest::Client, String> {
    http_client_with(None, None)
}

/// A TLS client certificate chain and its key, read from PEM files.
pub(crate) type ClientIdentity = (
    Vec<rustls::pki_types::CertificateDer<'static>>,
    rustls::pki_types::PrivateKeyDer<'static>,
);

/// Read the certificate chain and key `spec` names, or say why they cannot
/// be used.
pub(crate) fn client_identity(
    spec: &crate::config::ClientCertificateSpec,
) -> Result<ClientIdentity, String> {
    use rustls::pki_types::pem::PemObject;
    let chain = certificates(&spec.certificate_pem_file)?;
    let key = rustls::pki_types::PrivateKeyDer::from_pem_file(&spec.private_key_pem_file).map_err(
        |e| {
            format!(
                "private key {}: {}",
                spec.private_key_pem_file,
                key_fault(&e)
            )
        },
    )?;
    Ok((chain, key))
}

/// Why a private key file cannot be read. The parser's own text can quote the
/// file, and so the key.
fn key_fault(error: &rustls::pki_types::pem::Error) -> String {
    use rustls::pki_types::pem::Error;
    match error {
        Error::Io(error) => error.to_string(),
        Error::NoItemsFound => "no private key".to_string(),
        _ => "not a valid PEM file".to_string(),
    }
}

/// The certificates of the PEM file at `path`: at least one.
fn certificates(path: &str) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>, String> {
    use rustls::pki_types::pem::PemObject;
    let certificates = rustls::pki_types::CertificateDer::pem_file_iter(path)
        .and_then(|certs| certs.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("certificate {path}: {e}"))?;
    if certificates.is_empty() {
        return Err(format!("certificate {path}: no certificate"));
    }
    Ok(certificates)
}

/// The files of `spec`, read and checked as the TLS library will take them.
type TlsFiles = (
    Option<Vec<rustls::pki_types::CertificateDer<'static>>>,
    Option<ClientIdentity>,
);

fn tls_files(spec: &TlsClientSpec) -> Result<TlsFiles, (TlsClientKey, String)> {
    let ca = |reason| (TlsClientKey::CaCertificate, reason);
    let client = |reason| (TlsClientKey::ClientCertificate, reason);
    let mut store = rustls::RootCertStore::empty();
    let mut roots = None;
    if let Some(path) = &spec.ca_certificate_pem_file {
        let certificates = certificates(path).map_err(ca)?;
        for certificate in &certificates {
            store
                .add(certificate.clone())
                .map_err(|e| ca(format!("certificate {path}: {e}")))?;
        }
        roots = Some(certificates);
    }
    let mut identity = None;
    if let Some(certificate) = &spec.client_certificate {
        let (chain, key) = client_identity(certificate).map_err(client)?;
        rustls::ClientConfig::builder_with_provider(rtsp_runtime::tls_provider::crypto_provider())
            .with_safe_default_protocol_versions()
            .and_then(|builder| {
                builder
                    .with_root_certificates(store)
                    .with_client_auth_cert(chain.clone(), key.clone_key())
            })
            .map_err(|e| {
                client(format!(
                    "certificate {} with private key {}: {e}",
                    certificate.certificate_pem_file, certificate.private_key_pem_file
                ))
            })?;
        identity = Some((chain, key));
    }
    Ok((roots, identity))
}

/// Whether the files of `spec` can be used by this build, or which key names
/// one that cannot.
pub(crate) fn check_tls_files(spec: &TlsClientSpec) -> Result<(), (TlsClientKey, String)> {
    tls_files(spec).map(|_| ())
}

/// The TLS configuration `spec` describes: the platform trust store and no
/// client certificate when it names no file.
#[cfg(feature = "tls")]
pub(crate) fn tls_client_config(
    spec: &TlsClientSpec,
) -> Result<rtsp_runtime::tls::TlsClientConfig, (TlsClientKey, String)> {
    use rtsp_runtime::tls::{TlsClientConfig, TlsIdentity, TlsRoots};
    let (roots, identity) = tls_files(spec)?;
    let der = |certificates: Vec<rustls::pki_types::CertificateDer<'static>>| {
        certificates.iter().map(|c| c.to_vec()).collect::<Vec<_>>()
    };
    let config = TlsClientConfig::new(roots.map_or(TlsRoots::Platform, |roots| {
        TlsRoots::Certificates(der(roots))
    }));
    Ok(match identity {
        Some((chain, key)) => {
            config.with_client_identity(TlsIdentity::new(der(chain), key.secret_der().to_vec()))
        }
        None => config,
    })
}

/// [`http_client`] presenting `identity` to a server that asks for a client
/// certificate, and bounding connection setup by `connect_timeout`.
pub(crate) fn http_client_with(
    identity: Option<ClientIdentity>,
    connect_timeout: Option<Duration>,
) -> Result<reqwest::Client, String> {
    let provider = rtsp_runtime::tls_provider::crypto_provider();
    let verified = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(
            rtsp_runtime::tls_provider::platform_verifier().map_err(|e| e.to_string())?,
        );
    let tls = match identity {
        Some((chain, key)) => verified
            .with_client_auth_cert(chain, key)
            .map_err(|e| e.to_string())?,
        None => verified.with_no_client_auth(),
    };
    let mut builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(timeout) = connect_timeout {
        builder = builder.connect_timeout(timeout);
    }
    builder.build().map_err(crate::redact::http_error)
}

/// Events handed to the driver between two yields to the runtime, so a large queued burst cannot
/// hold a worker thread (or starve a current-thread runtime) for its whole length.
const EVENT_DRAIN_YIELD_EVERY: usize = 256;

/// Splits the session's track and sample events per programme, with the same programme policy
/// every transport shares ([`ProgramTracker`]).
pub(crate) struct EventIngest {
    tracker: ProgramTracker,
    known: BTreeMap<TrackId, TrackSpec>,
    stitch: Option<Stitcher>,
    jumps: ReportedJumps,
}

/// Tells which of the session's [`Event::Discontinuity`] reports are jumps of a programme's
/// timeline. The session also reports a new connection, a DASH Period boundary, and samples it had
/// to skip, after which the timeline may go on where it was.
///
/// A report is a jump when the programme's leading track (video, or its first audio track) then
/// moves by more than the thresholds the segmenter finds an unreported jump with. The segmenter
/// allows a forward step for the time that passed, because lost media looks the same; the report
/// settles that, so no time is allowed here.
struct ReportedJumps {
    thresholds: transmux::TimelineJumpConfig,
    programs: BTreeMap<Option<transmux::ProgramNumber>, ProgramJumps>,
}

#[derive(Default)]
struct ProgramJumps {
    /// The first of the tracks a detector watches: two video tracks that jump together are one
    /// jump.
    lead: Option<TrackId>,
    /// The presentation time of the last sample of the leading track, whichever track led then.
    last_us: Option<i128>,
    reported: Option<Report>,
}

/// A report whose jump has not been seen yet: the tracks of a source need not jump together.
#[derive(Clone, Copy)]
enum Report {
    Fresh,
    Until(i128),
}

impl ReportedJumps {
    fn new() -> Self {
        Self {
            thresholds: transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Server),
            programs: BTreeMap::new(),
        }
    }

    fn set_tracks(&mut self, specs: &[TrackSpec]) {
        let mut by_program: BTreeMap<_, Vec<TrackSpec>> = BTreeMap::new();
        for spec in specs {
            by_program
                .entry(spec.program_number)
                .or_default()
                .push(spec.clone());
        }
        self.programs
            .retain(|number, _| by_program.contains_key(number));
        for (number, specs) in by_program {
            let mut detector = transmux::JumpDetector::new(None);
            detector.on_tracks(&specs);
            let watched = specs.iter().map(|s| s.track_id);
            self.programs.entry(number).or_default().lead =
                watched.filter(|id| detector.watches(*id)).min();
        }
    }

    fn report(&mut self) {
        for program in self.programs.values_mut() {
            program.reported = Some(Report::Fresh);
        }
    }

    /// Whether `sample` is the first of its programme's new timeline.
    fn opens_timeline(&mut self, spec: &TrackSpec, sample: &transmux::Sample) -> bool {
        let Some(program) = self.programs.get_mut(&spec.program_number) else {
            return false;
        };
        let Some(pts) = sample.timing.and_then(|t| t.pts()) else {
            return false;
        };
        if program.lead != Some(spec.track_id) {
            return false;
        }
        let at_us = rescale(
            i128::from(pts),
            spec.timescale,
            Timescale::MICROS,
            Rounding::Nearest,
        );
        let back_us = span_us(self.thresholds.backward);
        let slack_us = span_us(self.thresholds.forward_slack);
        let jumped = program
            .last_us
            .replace(at_us)
            .is_some_and(|last_us| !(-back_us..=slack_us).contains(&(at_us - last_us)));
        match program.reported {
            Some(_) if jumped => {
                program.reported = None;
                true
            }
            Some(Report::Fresh) => {
                program.reported = Some(Report::Until(at_us.saturating_add(slack_us)));
                false
            }
            Some(Report::Until(end_us)) if at_us > end_us => {
                program.reported = None;
                false
            }
            _ => false,
        }
    }
}

fn span_us(span: Duration) -> i128 {
    i128::try_from(span.as_micros()).unwrap_or(i128::MAX)
}

impl EventIngest {
    pub(crate) fn new() -> Self {
        Self {
            tracker: ProgramTracker::new(crate::source::held_limits())
                .with_backlog_drop_observer(crate::source::count_ts_backlog_dropped),
            known: BTreeMap::new(),
            stitch: None,
            jumps: ReportedJumps::new(),
        }
    }

    /// Keeps one continuous sample timeline across the source's discontinuities (a DASH Period
    /// that restarts its clock, a skipped segment): the first sample after one is placed where
    /// the previous content ended. A `Trunk` feeds segmenters that expect time to move forward.
    pub(crate) fn stitching(mut self) -> Self {
        self.stitch = Some(Stitcher::default());
        self
    }

    fn tracks(&mut self, specs: Vec<TrackSpec>) {
        let current: BTreeMap<TrackId, TrackSpec> =
            specs.into_iter().map(|s| (s.track_id, s)).collect();
        let removed: Vec<TrackId> = self
            .known
            .keys()
            .filter(|id| !current.contains_key(id))
            .copied()
            .collect();
        for id in removed {
            self.known.remove(&id);
            self.tracker.track_removed(id);
        }
        for (id, spec) in current {
            match self.known.get(&id) {
                None => self.tracker.track_added(spec.clone()),
                Some(old) if *old != spec => self.tracker.track_updated(spec.clone()),
                Some(_) => continue,
            }
            self.known.insert(id, spec);
        }
        self.tracker.tracks_resolved();
    }
}

impl Stage for EventIngest {
    type In<'a> = Event;
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, input: Event, _now: stage::Instant) -> Result<(), Infallible> {
        match input {
            Event::Tracks(specs) => {
                if let Some(stitch) = self.stitch.as_mut() {
                    stitch.set_tracks(&specs);
                }
                self.jumps.set_tracks(&specs);
                self.tracks(specs);
            }
            Event::Sample {
                track, mut sample, ..
            } => {
                if let Some(spec) = self.known.get(&track)
                    && self.jumps.opens_timeline(spec, &sample)
                {
                    self.tracker.discontinuity(track);
                }
                if let Some(stitch) = self.stitch.as_mut() {
                    stitch.apply(track, std::slice::from_mut(&mut sample));
                }
                self.tracker.sample(track, sample);
            }
            Event::Discontinuity => {
                self.jumps.report();
                if let Some(stitch) = self.stitch.as_mut() {
                    stitch.discontinuity();
                }
            }
            Event::Damage(damage) => self.tracker.damage(damage),
            _ => {}
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.tracker.poll()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next { hint: 1 }
    }
}

impl IngestSession for EventIngest {
    type Request = bytes::Bytes;
}

enum Message {
    Response {
        conn: ConnId,
        status: http::StatusCode,
        headers: http::HeaderMap,
    },
    Data {
        conn: ConnId,
        bytes: Vec<u8>,
    },
    Closed {
        conn: ConnId,
        error: Option<String>,
    },
    Refused {
        conn: ConnId,
        error: String,
    },
}

/// What a failed or stalled attempt is reported as, chosen by the source.
pub(crate) struct SessionLabels {
    what: &'static str,
    connect: Duration,
    handshake: Duration,
    read: Duration,
    not_found_phase: Option<Phase>,
    session_retries: bool,
    reports_version: bool,
}

impl SessionLabels {
    pub(crate) fn new(what: &'static str, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        Self {
            what,
            connect: timeouts.connect,
            handshake: timeouts.handshake,
            read: timeouts.read_idle,
            not_found_phase: None,
            session_retries: false,
            reports_version: false,
        }
    }

    /// Logs each connection's RTSP version, its reason and a downgrade at info, and records
    /// them on the route's status.
    pub(crate) fn reports_rtsp_version(mut self) -> Self {
        self.reports_version = true;
        self
    }

    /// Reports a "not found" answer as the protocol error of `phase` that the route supervisor
    /// treats as permanent after repeated attempts, instead of an ordinary connect failure.
    pub(crate) fn not_found_in_phase(mut self, phase: Phase) -> Self {
        self.not_found_phase = Some(phase);
        self
    }

    /// Leaves request retries, backoff and reconnects to the session (a segmented source such
    /// as HLS retries each resource itself): a refused request, a not-found answer or a
    /// reconnect does not end the attempt. Only an authentication or permission refusal and a
    /// fatal session error do.
    pub(crate) fn session_retries(mut self) -> Self {
        self.session_retries = true;
        self
    }
}

/// Tells an operator when a segmented pull gives no new media although its manifests arrive (an
/// encoder pause, an event that has not started) and when it goes on. It never ends the attempt:
/// reconnecting to a source that answers brings no media.
#[derive(Default)]
struct MediaWatch {
    last_us: u64,
    silent: bool,
}

/// What [`MediaWatch::check`] found.
#[derive(Debug, PartialEq, Eq)]
enum MediaChange {
    Stopped,
    Resumed(Duration),
}

impl MediaWatch {
    fn on_media(&mut self, now_us: u64) -> Option<MediaChange> {
        let silence = now_us.saturating_sub(std::mem::replace(&mut self.last_us, now_us));
        std::mem::take(&mut self.silent)
            .then(|| MediaChange::Resumed(Duration::from_micros(silence)))
    }

    fn check(&mut self, now_us: u64, limit: Duration) -> Option<MediaChange> {
        let silence = Duration::from_micros(now_us.saturating_sub(self.last_us));
        if silence <= limit || self.silent {
            return None;
        }
        self.silent = true;
        Some(MediaChange::Stopped)
    }
}

pub(crate) struct SessionStep {
    session: Session,
    client: reqwest::Client,
    labels: SessionLabels,
    start: Instant,
    clock: std::sync::Arc<dyn HostClock>,
    resync: Option<Duration>,
    next_anchor_us: u64,
    tx: mpsc::Sender<Message>,
    rx: mpsc::Receiver<Message>,
    requests: BTreeMap<ConnId, JoinHandle<()>>,
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    sent: BTreeMap<ConnId, (String, u64)>,
    sockets: BTreeMap<ConnId, std::sync::Arc<UdpSocket>>,
    writers: BTreeMap<ConnId, BoxedWrite>,
    udp: UdpHost,
    tls: TlsHost,
    wakes: std::collections::BTreeSet<u64>,
    polled_at: u64,
    /// The last time the session was given: what it measures an exchange it starts from.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    told_at: u64,
    route_handle: std::sync::Arc<crate::route::RouteHandle>,
    feed_si: bool,
    media_seen: bool,
    finite: bool,
    media_watch: MediaWatch,
    quiet: crate::source::quiet_failures::QuietFailures,
    transport_error: Option<String>,
    /// A refused datagram send or read reports an earlier datagram's ICMP error, so it counts
    /// against the attempt only while the session keeps the connection: the session's own close
    /// of it already says how the connection ended (#4964), and a later datagram received on it
    /// shows the refusal was transient (#4975). A later send that succeeds shows nothing: the
    /// send after a reported ICMP error succeeds even when the peer is still gone.
    datagram_errors: BTreeMap<ConnId, String>,
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    injected_events: std::collections::VecDeque<Event>,
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    events_drained: usize,
}

impl SessionStep {
    pub(crate) fn open(
        url: &str,
        mut config: Config,
        credentials: Option<broadcast_auth::Credentials>,
        labels: SessionLabels,
        route_handle: std::sync::Arc<crate::route::RouteHandle>,
        feed_si: bool,
    ) -> Result<Self, MultimuxError> {
        config.preemptive_basic = true;
        let start = Instant::now();
        let now = stage::Instant::from_micros(0);
        let mut session = Session::open(
            Url::parse(url).map_err(|e| MultimuxError::Connect {
                reason: format!("{}: {e}", labels.what),
            })?,
            config,
            stage::Instant::from_micros(0),
        )
        .map_err(|e| match e {
            Error::InvalidConfig(field) => crate::config::invalid(
                ConfigField::RoutesInput,
                format!("{}: {}: {e}", labels.what, field.name()),
            ),
            Error::UnsupportedRtpMode(mode) => crate::config::invalid(
                ConfigField::RoutesInput,
                format!("{}: unsupported RTP mode ({mode})", labels.what),
            ),
            other => MultimuxError::Connect {
                reason: format!("{}: {other}", labels.what),
            },
        })?;
        if let Some(credentials) = credentials {
            session.set_credentials(credentials, now).map_err(|e| {
                MultimuxError::Auth(broadcast_auth::Error::ChallengeParse(
                    broadcast_auth::HttpAuthError::new(format!(
                        "{labels}: {e}",
                        labels = labels.what
                    )),
                ))
            })?;
        }
        let client = http_client().map_err(|e| MultimuxError::Connect {
            reason: format!("reqwest client: {e}"),
        })?;
        let (tx, rx) = mpsc::channel(MESSAGE_QUEUE);
        let mut step = Self {
            session,
            client,
            labels,
            start,
            clock: std::sync::Arc::new(SystemHostClock::new()),
            resync: None,
            next_anchor_us: 0,
            tx,
            rx,
            requests: BTreeMap::new(),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            sent: BTreeMap::new(),
            sockets: BTreeMap::new(),
            writers: BTreeMap::new(),
            udp: UdpHost::default(),
            tls: TlsHost::default(),
            wakes: std::collections::BTreeSet::new(),
            polled_at: 0,
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            told_at: 0,
            route_handle,
            feed_si,
            media_seen: false,
            finite: false,
            media_watch: MediaWatch::default(),
            quiet: Default::default(),
            transport_error: None,
            datagram_errors: BTreeMap::new(),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            injected_events: std::collections::VecDeque::new(),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            events_drained: 0,
        };
        step.anchor_wall_clock();
        Ok(step)
    }

    fn now_us(&self) -> u64 {
        self.clock.mono_us()
    }

    /// The host clock as the session's `now`.
    fn now(&self) -> stage::Instant {
        stage::Instant::from_micros(self.now_us())
    }

    /// Runs the opened session to its end: `Ok` when it ended on its own, `Err` when it failed,
    /// stalled or was cancelled.
    pub(crate) async fn run(
        mut self,
        ingest: EventIngest,
        trunk_config: media_plane::trunk::TrunkConfig,
        handshake: media_plane::ingress::HandshakePolicy,
        cancel: tokio_util::sync::CancellationToken,
        timeouts: broadcast_net::timeouts::Timeouts,
    ) -> Result<(), MultimuxError> {
        let route_handle = std::sync::Arc::clone(&self.route_handle);
        let driver = media_plane::ingress::IngestDriver::new(
            ingest,
            crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
        );
        crate::source::driver::run_ingest_scaffold(
            driver,
            &route_handle,
            cancel,
            timeouts,
            &mut tokio::io::sink(),
            &mut self,
            |never: std::convert::Infallible| match never {},
        )
        .await
    }

    /// Takes the session's instants from `clock` (monotonic microseconds since the source opened,
    /// and the UTC clock the session's wall-clock anchor is read from).
    pub(crate) fn with_clock(mut self, clock: std::sync::Arc<dyn HostClock>) -> Self {
        self.clock = clock;
        self.anchor_wall_clock();
        self
    }

    /// Re-reads the UTC clock into the session every `resync`, so the session's wall-clock anchor
    /// follows the host clock's own corrections.
    pub(crate) fn with_clock_resync(mut self, resync: Option<Duration>) -> Self {
        self.resync = resync;
        self.next_anchor_us = match resync {
            Some(span) => stage::Instant::from_micros(self.now_us())
                .checked_add(span)
                .map_or(u64::MAX, stage::Instant::as_micros),
            None => u64::MAX,
        };
        self
    }

    fn anchor_wall_clock(&mut self) {
        let now = self.now_us();
        let unix = self.clock.unix_us();
        if let Ok(read) = jiff::Timestamp::from_microsecond(i64::try_from(unix).unwrap_or(i64::MAX))
        {
            self.session
                .set_wall_clock(read, stage::Instant::from_micros(now));
        }
        self.next_anchor_us = match self.resync {
            Some(span) => stage::Instant::from_micros(now)
                .checked_add(span)
                .map_or(u64::MAX, stage::Instant::as_micros),
            None => u64::MAX,
        };
    }

    pub(crate) fn with_udp(mut self, udp: UdpHost) -> Self {
        self.udp = udp;
        self
    }

    pub(crate) fn with_tls(mut self, tls: TlsHost) -> Self {
        self.tls = tls;
        self
    }

    async fn perform_actions(&mut self) -> Result<(), MultimuxError> {
        let now = self.now();
        self.polled_at = now.as_micros();
        while let Some(action) = self.session.poll(now) {
            self.perform(action).await?;
        }
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        {
            self.told_at = now.as_micros();
        }
        Ok(())
    }

    async fn perform(&mut self, action: Action) -> Result<(), MultimuxError> {
        match action {
            Action::HttpRequest {
                conn,
                method,
                url,
                headers,
                byte_range,
                ..
            } => {
                let request = http_request(&self.client, &method, &url, &headers, byte_range)
                    .map_err(|reason| MultimuxError::Connect {
                        reason: format!("{}: {reason}", self.labels.what),
                    })?;
                #[cfg(all(test, feature = "whip", feature = "whep"))]
                self.sent.insert(conn, (url.to_string(), self.told_at));
                let tx = self.tx.clone();
                let task = tokio::spawn(fetch(request, conn, tx));
                self.requests.insert(conn, task);
            }
            Action::UdpBind {
                conn,
                addr,
                options,
            } => {
                let merged = self.udp.merged(options);
                let socket = self.udp.bind(addr, merged).await?;
                self.register_socket(conn, socket);
                self.session.on_connected(conn, self.now());
            }
            Action::UdpConnect {
                conn,
                host,
                port,
                options,
            } => {
                let outcome = self
                    .udp
                    .connect(&host.to_string(), port, self.udp.merged(options))
                    .await;
                match outcome {
                    Ok(socket) => {
                        self.register_socket(conn, socket);
                        self.session.on_connected(conn, self.now());
                    }
                    Err(e) => {
                        self.transport_error = Some(e.to_string());
                        self.session.on_closed(
                            conn,
                            Some(TransportError::other(e.to_string())),
                            self.now(),
                        );
                    }
                }
            }
            Action::TcpConnect {
                conn,
                host,
                port,
                tls,
                ..
            } => match self
                .tls
                .connect(&host, port, tls, self.labels.connect, self.labels.handshake)
                .await
            {
                Ok((reader, writer)) => {
                    let task = tokio::spawn(read_stream(reader, conn, self.tx.clone()));
                    self.requests.insert(conn, task);
                    self.writers.insert(conn, writer);
                    self.transport_error = None;
                    self.session.on_connected(conn, self.now());
                }
                Err(e) => self.fail_connection(conn, e),
            },
            Action::Send { conn, bytes } => {
                if let Some(writer) = self.writers.get_mut(&conn) {
                    if let Err(e) = write_bounded(writer, &bytes).await {
                        self.fail_connection(conn, e);
                    }
                } else if let Some(socket) = self.sockets.get(&conn)
                    && let Err(e) = socket.send(&bytes).await
                {
                    self.datagram_errors.insert(conn, e.to_string());
                }
            }
            Action::Close { conn } => {
                self.datagram_errors.remove(&conn);
                self.release(conn).await;
            }
            Action::WakeAt(at) => {
                self.wakes.insert(at.as_nanos().div_ceil(NANOS_PER_MICRO));
            }
            other => {
                return Err(MultimuxError::Connect {
                    reason: format!(
                        "{}: session asked for an action this host does not perform: {other:?}",
                        self.labels.what
                    ),
                });
            }
        }
        Ok(())
    }

    /// Lets the connection go: its writer, its socket and its reader task, waited for so that a
    /// socket the reader held is free when the same port is bound again.
    async fn release(&mut self, conn: ConnId) {
        self.writers.remove(&conn);
        self.sockets.remove(&conn);
        if let Some(task) = self.requests.remove(&conn) {
            task.abort();
            let _ = task.await;
        }
    }

    fn fail_connection(&mut self, conn: ConnId, error: String) {
        self.transport_error = Some(error.clone());
        self.writers.remove(&conn);
        self.session
            .on_closed(conn, Some(TransportError::other(error.clone())), self.now());
    }

    fn register_socket(&mut self, conn: ConnId, socket: UdpSocket) {
        let socket = std::sync::Arc::new(socket);
        let task = tokio::spawn(receive(
            std::sync::Arc::clone(&socket),
            conn,
            self.tx.clone(),
        ));
        self.requests.insert(conn, task);
        self.sockets.insert(conn, socket);
    }

    async fn apply(&mut self, message: Message) -> bool {
        let now = self.now();
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        {
            self.told_at = now.as_micros();
        }
        match message {
            Message::Response {
                conn,
                status,
                headers,
            } => {
                self.session.on_response(conn, status, &headers, now);
                false
            }
            Message::Data { conn, bytes } => {
                self.datagram_errors.remove(&conn);
                if self.feed_si {
                    self.route_handle.feed_si_ts(&bytes);
                }
                let before = self.session.payload_bytes();
                self.session.on_data(conn, &bytes, now);
                self.session.payload_bytes() > before
            }
            Message::Closed { conn, error } => {
                #[cfg(all(test, feature = "whip", feature = "whep"))]
                if let Some((url, sent)) = self.sent.remove(&conn) {
                    exchanges::note(&url, now.as_micros().saturating_sub(sent));
                }
                self.release(conn).await;
                let held = self.datagram_errors.remove(&conn);
                if let Some(error) = error.as_ref().or(held.as_ref()) {
                    self.transport_error = Some(error.clone());
                }
                self.session
                    .on_closed(conn, error.map(TransportError::from), now);
                false
            }
            Message::Refused { conn, error } => {
                if self.sockets.contains_key(&conn) {
                    self.datagram_errors.insert(conn, error);
                }
                false
            }
        }
    }

    fn next_event(&mut self) -> Option<Event> {
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        if let Some(event) = self.injected_events.pop_front() {
            return Some(event);
        }
        self.session.next_event()
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn inject_events(&mut self, events: impl IntoIterator<Item = Event>) {
        self.injected_events.extend(events);
    }

    async fn drain_events(&mut self, driver: &mut IngestDriver<EventIngest>) -> Verdict {
        let now = ts(self.start, Instant::now());
        let mut verdict = Verdict::Continue;
        let mut drained = 0usize;
        while let Some(event) = self.next_event() {
            drained += 1;
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            {
                self.events_drained = drained;
            }
            if drained.is_multiple_of(EVENT_DRAIN_YIELD_EVERY) {
                tokio::task::yield_now().await;
            }
            match event {
                Event::Tracks(_) | Event::Sample { .. } => {
                    self.media_seen = true;
                    if matches!(event, Event::Sample { .. }) {
                        self.quiet.media();
                        let change = self.media_watch.on_media(self.now_us());
                        self.report_media(change);
                    }
                    verdict = verdict.max(Verdict::Fed);
                    driver.feed(event, now);
                }
                Event::Discontinuity | Event::Damage(_) => driver.feed(event, now),
                Event::ConnectionLost { cause } if !self.labels.session_retries => {
                    verdict = verdict.max(self.loss_verdict(cause));
                }
                Event::Status(Status::Reconnecting { .. }) if !self.labels.session_retries => {}
                Event::Status(Status::Stalled { .. }) => {}
                Event::Finite { .. } => self.finite = true,
                Event::RtspVersion(chosen) if self.labels.reports_version => {
                    self.route_handle
                        .note_rtsp_version(crate::route::RtspVersionStatus {
                            version: chosen.version.name(),
                            reason: chosen.reason.name(),
                            downgrade: chosen.downgrade,
                        });
                    tracing::info!(
                        source = self.labels.what,
                        version = chosen.version.name(),
                        reason = chosen.reason.name(),
                        downgrade = chosen.downgrade,
                        "rtsp version chosen for this connection",
                    );
                }
                Event::Status(Status::Ended) => verdict = verdict.max(Verdict::Ended),
                other => {
                    if let Some(class) = other.attempt_failure(self.labels.session_retries) {
                        verdict = verdict.max(Verdict::Failed(self.failure_error(class)));
                    } else if self.labels.session_retries {
                        self.quiet.note(self.labels.what, &other);
                    } else if let Some(encoding) =
                        crate::source::quiet_failures::refused_encoding(&other)
                    {
                        verdict = verdict.max(Verdict::Failed(MultimuxError::Connect {
                            reason: format!(
                                "{}: the server answered with Content-Encoding {encoding}",
                                self.labels.what
                            ),
                        }));
                    }
                }
            }
        }
        verdict
    }

    fn failure_error(&self, class: AttemptFailure<'_>) -> MultimuxError {
        let what = self.labels.what;
        let auth = |detail: String| {
            MultimuxError::Auth(broadcast_auth::Error::LoginRefused(
                broadcast_auth::HttpAuthError::new(format!("{what}: {detail}")),
            ))
        };
        match class {
            AttemptFailure::NotFound => match self.labels.not_found_phase {
                Some(phase) => MultimuxError::Protocol {
                    phase,
                    kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
                },
                None => self.http_error(http::StatusCode::NOT_FOUND),
            },
            AttemptFailure::Forbidden { status } => auth(format!("HTTP {status}")),
            AttemptFailure::Refused { status } => self.http_error(status),
            AttemptFailure::AuthRequired => auth("authentication required".to_owned()),
            AttemptFailure::RequestRefused { phase, status } => MultimuxError::Protocol {
                phase: request_phase(phase),
                kind: ProtocolFailure::Other {
                    reason: format!("non-success status {status}"),
                },
            },
            AttemptFailure::ConnectionEnded {
                kind: broadcast_client::ErrorKind::SrtRejected { reason },
            } => MultimuxError::Connect {
                reason: format!("{what}: the peer refused the handshake: {reason}"),
            },
            AttemptFailure::ConnectionEnded { kind } => MultimuxError::Connect {
                reason: format!("{what}: {}", kind.name()),
            },
            AttemptFailure::FetchUnauthorised { kind } => auth(kind.name().to_owned()),
            AttemptFailure::Permanent { kind } | AttemptFailure::Fatal { kind } => {
                MultimuxError::Session {
                    what,
                    kind: kind.clone(),
                }
            }
            _ => MultimuxError::Connect {
                reason: format!("{what}: attempt failed"),
            },
        }
    }

    fn http_error(&self, status: http::StatusCode) -> MultimuxError {
        if status == http::StatusCode::UNAUTHORIZED {
            MultimuxError::Auth(broadcast_auth::Error::LoginRefused(
                broadcast_auth::HttpAuthError::new(format!("{}: {status}", self.labels.what)),
            ))
        } else {
            MultimuxError::Connect {
                reason: format!("{}: HTTP {status}", self.labels.what),
            }
        }
    }

    /// What a lost connection means for this attempt: a live body that simply ends is a clean
    /// end, everything else is a failed attempt. A connection whose streams were announced
    /// before it went quiet counts as one that played.
    fn loss_verdict(&self, cause: LossCause) -> Verdict {
        let what = self.labels.what;
        let failed = |reason: String| Verdict::Failed(MultimuxError::Connect { reason });
        let held = self.datagram_errors.values().next();
        if let Some(error) = self.transport_error.as_ref().or(held) {
            return failed(format!("{what} stream read: {error}"));
        }
        match cause {
            LossCause::Stalled => failed(format!(
                "{what} stream read: no data within {:?}",
                self.labels.read
            )),
            LossCause::Truncated => failed(format!("{what} stream read: truncated transfer")),
            LossCause::Ended => Verdict::Ended,
            _ if self.media_seen => Verdict::Ended,
            _ => failed(format!(
                "{what} handshake timed out: no media within {:?}",
                self.labels.connect
            )),
        }
    }
}

impl Drop for SessionStep {
    fn drop(&mut self) {
        for task in self.requests.values() {
            task.abort();
        }
    }
}

fn request_phase(phase: RequestPhase) -> Phase {
    match phase {
        RequestPhase::Describe => Phase::Describe,
        RequestPhase::Setup => Phase::Setup,
        RequestPhase::Play => Phase::Play,
        _ => Phase::Other(phase.name()),
    }
}

enum Verdict {
    Continue,
    Fed,
    Ended,
    Failed(MultimuxError),
}

impl Verdict {
    fn rank(&self) -> u8 {
        match self {
            Verdict::Continue => 0,
            Verdict::Fed => 1,
            Verdict::Ended => 2,
            Verdict::Failed(_) => 3,
        }
    }

    fn max(self, other: Verdict) -> Verdict {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

impl SessionStep {
    fn report_media(&self, change: Option<MediaChange>) {
        let source = self.labels.what;
        match change {
            Some(MediaChange::Stopped) => {
                metrics::counter!(
                    crate::prometheus::SOURCE_MEDIA_STALLS_TOTAL,
                    "route" => self.route_handle.name().to_string()
                )
                .increment(1);
                tracing::warn!(
                    source,
                    limit = ?self.labels.read,
                    "the source answers but gives no new media, waiting for it",
                );
            }
            Some(MediaChange::Resumed(silence)) => {
                tracing::info!(source, ?silence, "the source gives media again");
            }
            None => {}
        }
    }

    /// How long to wait for a message before the session must be polled again, given the clock
    /// reading `now`. A wake is forgotten only once the session has been polled at or after it:
    /// a wake that fell between the last poll and `now` (a descheduled task, a slow `drain_events`)
    /// is still owed a poll, and the session never re-announces a deadline it already announced,
    /// so dropping it would leave the keepalive unsent until the next message or the full `window`.
    fn wait_for_wake(&mut self, now: u64, window: Duration) -> Duration {
        while self.wakes.first().is_some_and(|at| *at <= self.polled_at) {
            self.wakes.pop_first();
        }
        let until_wake = self.wakes.first().map_or(window, |at| {
            self.clock
                .real_duration(Duration::from_micros(at.saturating_sub(now)))
        });
        window.min(until_wake)
    }
}

impl IngestStep<EventIngest> for SessionStep {
    async fn step(
        &mut self,
        driver: &mut IngestDriver<EventIngest>,
        window: Duration,
    ) -> StepOutcome {
        if self.resync.is_some() && self.now_us() >= self.next_anchor_us {
            self.anchor_wall_clock();
        }
        if let Err(e) = self.perform_actions().await {
            return StepOutcome::Failed(e);
        }
        let mut received = false;
        let mut verdict = self.drain_events(driver).await;
        if matches!(verdict, Verdict::Continue) {
            let wait = self.wait_for_wake(self.now_us(), window);
            if let Ok(Some(message)) = tokio::time::timeout(wait, self.rx.recv()).await {
                received = self.apply(message).await;
            }
            if let Err(e) = self.perform_actions().await {
                return StepOutcome::Failed(e);
            }
            verdict = self.drain_events(driver).await;
        }
        if received && self.labels.session_retries && !self.finite {
            let change = self.media_watch.check(self.now_us(), self.labels.read);
            self.report_media(change);
        }
        match verdict {
            Verdict::Failed(e) => StepOutcome::Failed(e),
            Verdict::Ended => StepOutcome::Eof,
            Verdict::Fed => StepOutcome::Received,
            Verdict::Continue if received => StepOutcome::Received,
            Verdict::Continue => StepOutcome::Idle,
        }
    }

    fn stalled(&self, read: Duration) -> MultimuxError {
        MultimuxError::Connect {
            reason: format!("{} stream read: no data within {read:?}", self.labels.what),
        }
    }

    async fn farewell(&mut self) {
        self.session.close(self.now());
        if let Err(e) = self.perform_actions().await {
            tracing::debug!(error = %e, "{}: farewell not delivered", self.labels.what);
        }
    }
}

fn http_request(
    client: &reqwest::Client,
    method: &http::Method,
    url: &url::Url,
    headers: &http::HeaderMap,
    byte_range: Option<broadcast_core::range::ByteRange>,
) -> Result<reqwest::RequestBuilder, String> {
    let method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut request = client.request(method, url.clone());
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(span) = byte_range {
        request = request.header(
            reqwest::header::RANGE,
            broadcast_net::range::range_header(span).map_err(|e| e.to_string())?,
        );
    }
    Ok(request)
}

/// The time, as the session counts it, from issuing each request a test pull made to the
/// end of its answer.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) mod exchanges {
    use std::sync::Mutex;

    static LOG: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

    pub(super) fn note(url: &str, micros: u64) {
        LOG.lock().expect("lock").push((url.to_owned(), micros));
    }

    /// The longest, microseconds, of the requests to URLs that begin with `prefix`.
    pub(crate) fn longest(prefix: &str) -> u64 {
        LOG.lock()
            .expect("lock")
            .iter()
            .filter(|(url, _)| url.starts_with(prefix))
            .map(|(_, micros)| *micros)
            .max()
            .unwrap_or(0)
    }
}

async fn fetch(request: reqwest::RequestBuilder, conn: ConnId, tx: mpsc::Sender<Message>) {
    let closed = |error: Option<String>| Message::Closed { conn, error };
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => {
            let _ = tx.send(closed(Some(crate::redact::http_error(e)))).await;
            return;
        }
    };
    let head = Message::Response {
        conn,
        status: response.status(),
        headers: response.headers().clone(),
    };
    if tx.send(head).await.is_err() {
        return;
    }
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let message = match chunk {
            Ok(bytes) => Message::Data {
                conn,
                bytes: bytes.to_vec(),
            },
            Err(e) => {
                let _ = tx.send(closed(Some(crate::redact::http_error(e)))).await;
                return;
            }
        };
        if tx.send(message).await.is_err() {
            return;
        }
    }
    let _ = tx.send(closed(None)).await;
}

/// How the host obtains the datagram socket a session asks for with [`Action::UdpBind`]: a
/// socket the caller already bound is used once, every other bind follows the route's options.
#[derive(Default)]
pub(crate) struct UdpHost {
    pub(crate) prebound: Option<UdpSocket>,
    pub(crate) options: broadcast_net::net::UdpOptions,
}

impl UdpHost {
    /// The route's own socket options are the base when the session leaves a
    /// value unset (the receive-buffer default and any configured reuse); the
    /// session's join is the route's when the route configured one.
    fn merged(&self, options: broadcast_net::net::UdpOptions) -> broadcast_net::net::UdpOptions {
        let mut merged = self.options.clone();
        if options.recv_buffer_bytes.is_some() {
            merged.recv_buffer_bytes = options.recv_buffer_bytes;
        }
        merged.reuse_address |= options.reuse_address;
        merged.reuse_port |= options.reuse_port;
        if let Some(join) = options.join {
            merged = merged.with_join(join);
        }
        merged
    }

    async fn connect(
        &self,
        host: &str,
        port: u16,
        options: broadcast_net::net::UdpOptions,
    ) -> Result<UdpSocket, MultimuxError> {
        let peer = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| MultimuxError::Connect {
                reason: format!("udp resolve {host}: {e}"),
            })?
            .next()
            .ok_or_else(|| MultimuxError::Connect {
                reason: format!("udp resolve {host}: no address"),
            })?;
        let local: std::net::SocketAddr = if peer.is_ipv6() {
            (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
        } else {
            (std::net::Ipv4Addr::UNSPECIFIED, 0).into()
        };
        let socket = crate::source::udp::bind_udp(&local.to_string(), None, options).await?;
        socket
            .connect(peer)
            .await
            .map_err(|e| MultimuxError::Connect {
                reason: format!("udp connect {peer}: {e}"),
            })?;
        Ok(socket)
    }

    async fn bind(
        &mut self,
        addr: std::net::SocketAddr,
        options: broadcast_net::net::UdpOptions,
    ) -> Result<UdpSocket, MultimuxError> {
        if let Some(socket) = self.prebound.take() {
            return Ok(socket);
        }
        // A multicast bind joins the group named in `options.join` from the
        // unspecified address of the group's family; a unicast bind is the
        // literal `addr` itself.
        let bind_addr = match &options.join {
            Some(_) => {
                let any = if addr.is_ipv6() {
                    std::net::Ipv6Addr::UNSPECIFIED.into()
                } else {
                    std::net::Ipv4Addr::UNSPECIFIED.into()
                };
                std::net::SocketAddr::new(any, addr.port())
            }
            None => addr,
        };
        crate::source::udp::bind_udp(&bind_addr.to_string(), None, options).await
    }
}

async fn receive(socket: std::sync::Arc<UdpSocket>, conn: ConnId, tx: mpsc::Sender<Message>) {
    let mut buf = vec![0u8; crate::source::TS_READ_BYTES];
    loop {
        let message = match socket.recv(&mut buf).await {
            Ok(n) => Message::Data {
                conn,
                bytes: buf[..n].to_vec(),
            },
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => Message::Refused {
                conn,
                error: e.to_string(),
            },
            Err(e) => {
                let _ = tx
                    .send(Message::Closed {
                        conn,
                        error: Some(e.to_string()),
                    })
                    .await;
                return;
            }
        };
        if tx.send(message).await.is_err() {
            return;
        }
    }
}

type BoxedRead = Box<dyn AsyncRead + Send + Unpin>;
type BoxedWrite = Box<dyn AsyncWrite + Send + Unpin>;

const TCP_READ_BUFFER: usize = 64 * 1024;

async fn write_bounded(writer: &mut BoxedWrite, bytes: &[u8]) -> Result<(), String> {
    let write_timeout = crate::source::driver::DEFAULT_WRITE_TIMEOUT;
    match tokio::time::timeout(write_timeout, writer.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("write: {e}")),
        Err(_) => Err(format!(
            "write: one protocol message not accepted within {write_timeout:?}"
        )),
    }
}

async fn read_stream(mut reader: BoxedRead, conn: ConnId, tx: mpsc::Sender<Message>) {
    let mut buf = vec![0u8; TCP_READ_BUFFER];
    loop {
        let message = match reader.read(&mut buf).await {
            Ok(0) => Message::Closed { conn, error: None },
            Ok(n) => Message::Data {
                conn,
                bytes: buf[..n].to_vec(),
            },
            Err(e) => Message::Closed {
                conn,
                error: Some(e.to_string()),
            },
        };
        let end = matches!(message, Message::Closed { .. });
        if tx.send(message).await.is_err() || end {
            return;
        }
    }
}

/// How the host opens the TCP connection a session asks for with [`Action::TcpConnect`]: plain,
/// or TLS verified against `config` (the public-CA bundle when none is given).
#[derive(Default)]
pub(crate) struct TlsHost {
    #[cfg(feature = "tls")]
    pub(crate) config: Option<rtsp_runtime::tls::TlsClientConfig>,
}

impl TlsHost {
    /// The host of a pull whose TLS settings are `spec`, its files read now.
    #[cfg(feature = "tls")]
    pub(crate) fn from_files(spec: &TlsClientSpec) -> Result<Self, String> {
        let config = tls_client_config(spec).map_err(|(_, reason)| reason)?;
        Ok(Self {
            config: Some(config),
        })
    }

    #[cfg(not(feature = "tls"))]
    pub(crate) fn from_files(_spec: &TlsClientSpec) -> Result<Self, String> {
        Ok(Self::default())
    }

    async fn connect(
        &self,
        host: &str,
        port: u16,
        tls: bool,
        connect_timeout: Duration,
        handshake_timeout: Duration,
    ) -> Result<(BoxedRead, BoxedWrite), String> {
        let addr = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let tcp = tokio::time::timeout(connect_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| format!("connect {addr}: no response within {connect_timeout:?}"))?
            .map_err(|e| format!("connect {addr}: {e}"))?;
        if !tls {
            let (reader, writer) = tcp.into_split();
            return Ok((
                Box::new(reader) as BoxedRead,
                Box::new(writer) as BoxedWrite,
            ));
        }
        tokio::time::timeout(handshake_timeout, self.handshake(host, &addr, tcp))
            .await
            .map_err(|_| {
                format!("TLS handshake {addr}: no response within {handshake_timeout:?}")
            })?
    }

    #[cfg(feature = "tls")]
    async fn handshake(
        &self,
        host: &str,
        addr: &str,
        tcp: TcpStream,
    ) -> Result<(BoxedRead, BoxedWrite), String> {
        let config = self
            .config
            .clone()
            .unwrap_or_else(rtsp_runtime::tls::TlsClientConfig::platform_roots);
        let stream = rtsp_runtime::tls::connect(tcp, host, &config)
            .await
            .map_err(|e| format!("TLS handshake {addr}: {}", crate::error::with_causes(&e)))?;
        let (reader, writer) = tokio::io::split(stream);
        Ok((Box::new(reader), Box::new(writer)))
    }

    #[cfg(not(feature = "tls"))]
    async fn handshake(
        &self,
        _host: &str,
        addr: &str,
        _tcp: TcpStream,
    ) -> Result<(BoxedRead, BoxedWrite), String> {
        Err(format!(
            "TLS requires multimux's `tls` feature; cannot connect to {addr}"
        ))
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;
    use broadcast_client::ErrorKind;
    use std::num::NonZeroU32;

    #[test]
    fn an_empty_byte_range_is_never_sent_as_a_request() {
        let client = http_client().unwrap();
        let url: url::Url = "http://127.0.0.1/seg.m4s".parse().unwrap();
        let headers = http::HeaderMap::new();
        let request = |range| http_request(&client, &http::Method::GET, &url, &headers, range);
        assert!(request(Some(broadcast_core::range::ByteRange::new(8, 0))).is_err());
        let built = request(Some(broadcast_core::range::ByteRange::new(8, 4)))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(built.headers()[reqwest::header::RANGE], "bytes=8-11");
    }

    #[tokio::test]
    async fn a_connected_datagram_socket_applies_the_session_s_socket_options() {
        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = peer.local_addr().unwrap().port();
        let mut granted = Vec::new();
        for request in [128 * 1024u32, 512 * 1024] {
            let options = broadcast_net::net::UdpOptions::new()
                .with_recv_buffer_bytes(NonZeroU32::new(request).unwrap());
            let socket = UdpHost::default()
                .connect("127.0.0.1", port, options)
                .await
                .unwrap();
            granted.push(broadcast_net::udp_bind::recv_buffer_size(&socket).unwrap());
        }
        assert!(
            granted[1] > granted[0],
            "asked 131072 then 524288: granted {granted:?}"
        );
    }

    #[test]
    fn a_config_the_session_refuses_is_the_route_config_error_with_its_field() {
        let mut config = broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .into_relay();
        config.kind = broadcast_client::SourceKind::Udp;
        config.udp.reorder_packets = 0;
        let labels = SessionLabels::new("ts/udp", crate::source::default_timeouts());
        let route_handle = std::sync::Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        ));
        let error = SessionStep::open(
            "udp://127.0.0.1:5000",
            config,
            None,
            labels,
            route_handle,
            false,
        )
        .err()
        .expect("the session refuses the config");
        assert!(
            matches!(
                &error,
                MultimuxError::ConfigInvalid { field, .. } if *field == ConfigField::RoutesInput
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_fixed_sdp_in_an_unsupported_rtp_mode_is_a_config_error_not_a_retried_connect() {
        let mut config = broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .into_relay();
        config.kind = broadcast_client::SourceKind::Rtp;
        config.udp.sdp = Some(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 5004 RTP/AVP 96\r\n\
             a=rtpmap:96 H265/90000\r\na=fmtp:96 sprop-max-don-diff=2\r\n"
                .to_string(),
        );
        let labels = SessionLabels::new("rtp", crate::source::default_timeouts());
        let route_handle = std::sync::Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        ));
        let error = SessionStep::open(
            "rtp://127.0.0.1:5004",
            config,
            None,
            labels,
            route_handle,
            false,
        )
        .err()
        .expect("the session refuses the SDP");
        assert!(
            matches!(
                &error,
                MultimuxError::ConfigInvalid { field, reason }
                    if *field == ConfigField::RoutesInput && reason.contains("sprop-max-don-diff")
            ),
            "{error:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_large_queued_event_burst_does_not_starve_another_task() {
        use broadcast_client::Action;
        use broadcast_core::ids::TrackId;
        use media_plane::ts_session::test_support::{build_ts_bytes, handshake};

        let ring = |n: usize| std::num::NonZeroUsize::new(n).expect("non-zero ring");
        let labels = SessionLabels::new("ts/http", crate::source::default_timeouts());
        let route_handle = std::sync::Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        ));
        let mut step = SessionStep::open(
            "http://127.0.0.1:1/stream.ts",
            broadcast_client::Config::for_profile(
                broadcast_core::Profile::Server,
                broadcast_client::SourceKind::Auto,
            )
            .into_relay(),
            None,
            labels,
            route_handle,
            false,
        )
        .expect("open");
        let conn = loop {
            match step.session.poll(stage::Instant::from_micros(0)) {
                Some(Action::HttpRequest { conn, .. }) => break conn,
                Some(_) => {}
                None => panic!("the session issued no request"),
            }
        };
        let frames = 4 * EVENT_DRAIN_YIELD_EVERY as u32;
        step.session.on_response(
            conn,
            http::StatusCode::OK,
            &http::HeaderMap::new(),
            stage::Instant::from_micros(1),
        );
        step.session.on_data(
            conn,
            &build_ts_bytes(TrackId::new(1), 0xAB, frames),
            stage::Instant::from_micros(2),
        );
        let mut driver = IngestDriver::new(
            EventIngest::new(),
            crate::source::base_ingest_config(handshake()).with_trunk(
                crate::source::base_trunk_config()
                    .with_timed_capacity(ring(8192))
                    .with_sparse_capacity(ring(64))
                    .with_segment_capacity(ring(8))
                    .with_event_capacity(ring(8))
                    .with_part_capacity(ring(8)),
            ),
        );
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&ran);
        tokio::spawn(async move { flag.store(true, std::sync::atomic::Ordering::SeqCst) });
        let verdict = step.drain_events(&mut driver).await;
        assert!(matches!(verdict, Verdict::Fed));
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "draining a large burst must yield to the runtime"
        );
    }

    fn events(ingest: &mut EventIngest) -> Vec<SessionEvent> {
        std::iter::from_fn(|| Stage::poll(ingest)).collect()
    }

    fn spec(track: u32, changed: bool) -> TrackSpec {
        let mut spec = media_plane::ts_session::test_support::track_spec(TrackId::new(track));
        if changed {
            spec.es_info_descriptors = vec![0x00];
        }
        spec
    }

    #[test]
    fn a_track_set_change_is_reported_once_and_a_removed_track_dropped() {
        let mut ingest = EventIngest::new();
        ingest
            .feed(
                Event::Tracks(vec![spec(1, false), spec(2, false)]),
                stage::Instant::ZERO,
            )
            .expect("feed");
        let first = events(&mut ingest);
        assert_eq!(first.len(), 2, "Established then NewProgram");
        assert!(matches!(&first[0], SessionEvent::Established));
        assert!(matches!(
            &first[1],
            SessionEvent::NewProgram { tracks, .. } if tracks.len() == 2
        ));

        ingest
            .feed(Event::Tracks(vec![spec(1, false)]), stage::Instant::ZERO)
            .expect("feed");
        let removed = events(&mut ingest);
        assert_eq!(removed.len(), 1, "a removed track changes the set");
        match &removed[0] {
            SessionEvent::TracksChanged { tracks, .. } => {
                assert_eq!(tracks.len(), 1, "only track 1 remains");
                assert_eq!(tracks[0].track_id, TrackId::new(1));
            }
            other => panic!("expected TracksChanged, got {other:?}"),
        }

        ingest
            .feed(Event::Tracks(vec![spec(1, false)]), stage::Instant::ZERO)
            .expect("feed");
        assert!(
            events(&mut ingest).is_empty(),
            "an unchanged track set is not a change"
        );

        ingest
            .feed(Event::Tracks(vec![spec(1, true)]), stage::Instant::ZERO)
            .expect("feed");
        let updated = events(&mut ingest);
        assert_eq!(updated.len(), 1, "a changed spec is announced once");
        match &updated[0] {
            SessionEvent::TracksChanged { tracks, .. } => {
                assert_eq!(tracks.len(), 1);
                assert_eq!(tracks[0].es_info_descriptors, vec![0x00]);
            }
            other => panic!("expected TracksChanged, got {other:?}"),
        }
    }

    /// Every source that hands this host a broadcast-client [`Event`] stream
    /// publishes its reader's reports as [`Event::Damage`]; the ingest must
    /// carry each one to the driver, attributed to the programme that owns the
    /// track it names, or an origin never sees the loss.
    #[test]
    fn a_damage_report_reaches_the_driver_with_its_programme() {
        let mut ingest = EventIngest::new();
        ingest
            .feed(
                Event::Tracks(vec![spec(1, false), spec(2, false)]),
                stage::Instant::ZERO,
            )
            .expect("feed");
        let _ = events(&mut ingest);
        let report = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDropped,
            broadcast_core::damage::Severity::Degraded,
            "media segment",
        )
        .with_track(broadcast_core::ids::TrackId::new(2));
        ingest
            .feed(Event::Damage(report.clone()), stage::Instant::ZERO)
            .expect("feed");
        let reported = events(&mut ingest);
        assert_eq!(reported.len(), 1, "one report in, one report out");
        match &reported[0] {
            SessionEvent::Damage {
                program, damage, ..
            } => {
                assert_eq!(*program, Some(media_plane::ingress::ProgramId::new(0)));
                assert_eq!(damage, &report);
            }
            other => panic!("expected Damage, got {other:?}"),
        }
    }

    /// What reaches the driver of `(track, seconds)` samples of two programmes, each with a video
    /// track; `None` is a report. A discontinuity shows as the programme it is for.
    fn breaks(ingest: &mut EventIngest, input: &[Option<(u32, i64)>]) -> Vec<Result<i64, u32>> {
        let specs = [1u32, 2].map(|n| {
            media_plane::ts_session::test_support::track_spec(TrackId::new(n)).with_program(
                transmux::ProgramNumber::new(u16::try_from(n).expect("fits")),
            )
        });
        let mut feed = |event| {
            ingest.feed(event, stage::Instant::ZERO).expect("feed");
        };
        feed(Event::Tracks(specs.to_vec()));
        for item in input {
            feed(match *item {
                None => Event::Discontinuity,
                Some((track, seconds)) => {
                    let at = Some(seconds * 90_000);
                    Event::Sample {
                        track: TrackId::new(track),
                        sample: transmux::Sample::new(vec![0], at, at, Some(90_000), true)
                            .expect("timing"),
                        join: None,
                    }
                }
            });
        }
        events(ingest)
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Discontinuity { program } => Some(Err(program.get())),
                SessionEvent::Sample { sample, .. } => {
                    Some(Ok(sample.timing.and_then(|t| t.dts())? / 90_000))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reported_jump_reaches_the_driver_before_its_first_sample_in_each_programme() {
        let new = || EventIngest::new();
        for to in [18, 2, 3_610] {
            assert_eq!(
                breaks(
                    &mut new(),
                    &[
                        Some((1, 10)),
                        Some((2, 10)),
                        None,
                        Some((1, to)),
                        Some((2, 11)),
                        Some((1, to + 1)),
                        Some((2, to)),
                    ]
                ),
                [
                    Ok(10),
                    Ok(10),
                    Err(0),
                    Ok(to),
                    Ok(11),
                    Ok(to + 1),
                    Err(1),
                    Ok(to)
                ],
                "to {to}"
            );
        }
    }

    /// Two video tracks of one programme jump together: the first one's jump is the programme's.
    #[test]
    fn the_first_video_track_reports_for_its_programme() {
        let mut ingest = EventIngest::new();
        let mut feed = |event| ingest.feed(event, stage::Instant::ZERO).expect("feed");
        feed(Event::Tracks(vec![spec(1, false), spec(2, false)]));
        let sample = |track: u32, seconds: i64| {
            let at = Some(seconds * 90_000);
            Event::Sample {
                track: TrackId::new(track),
                sample: transmux::Sample::new(vec![0], at, at, Some(90_000), true).expect("timing"),
                join: None,
            }
        };
        feed(sample(1, 10));
        feed(sample(2, 10));
        feed(Event::Discontinuity);
        for (track, seconds) in [(2, 90), (1, 90), (2, 91)] {
            feed(sample(track, seconds));
        }
        let order: Vec<Option<u32>> = events(&mut ingest)
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Discontinuity { .. } => Some(None),
                SessionEvent::Sample { track_id, .. } => Some(Some(track_id.value())),
                _ => None,
            })
            .collect();
        assert_eq!(order, [Some(1), Some(2), Some(2), None, Some(1), Some(2)]);
    }

    #[test]
    fn a_report_without_a_jump_is_no_discontinuity() {
        let mut ingest = EventIngest::new();
        let goes_on = [Some((1, 10)), None, Some((1, 11)), Some((1, 14))];
        assert_eq!(breaks(&mut ingest, &goes_on), [Ok(10), Ok(11), Ok(14)]);
        let mut ingest = EventIngest::new();
        let first = [None, Some((1, 500)), Some((1, 501))];
        assert_eq!(breaks(&mut ingest, &first), [Ok(500), Ok(501)]);
    }

    /// A report is spent once the timeline has gone on: media lost much later is lost media.
    #[test]
    fn a_report_does_not_wait_for_ever() {
        let mut ingest = EventIngest::new();
        let mut input = vec![Some((1, 10)), None];
        input.extend((11..=17).map(|s| Some((1, s))));
        input.push(Some((1, 40)));
        assert!(breaks(&mut ingest, &input).iter().all(Result::is_ok));
    }

    /// A DASH pull keeps one timeline in the trunk, and still says where the source's own jumped.
    #[test]
    fn a_stitched_jump_is_reported_too() {
        let mut ingest = EventIngest::new().stitching();
        assert_eq!(
            breaks(
                &mut ingest,
                &[Some((1, 10)), None, Some((1, 2)), Some((1, 3))]
            ),
            [Ok(10), Err(0), Ok(11), Ok(12)]
        );
        let mut ingest = EventIngest::new().stitching();
        assert_eq!(
            breaks(&mut ingest, &[Some((1, 10)), None, Some((1, 11))]),
            [Ok(10), Ok(11)]
        );
    }

    #[test]
    fn event_ingest_demands_another_event() {
        let ingest = EventIngest::new();
        assert_eq!(Stage::demand(&ingest), Demand::Next { hint: 1 });
    }

    fn test_route() -> std::sync::Arc<crate::route::RouteHandle> {
        std::sync::Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        ))
    }

    fn test_driver() -> IngestDriver<EventIngest> {
        IngestDriver::new(
            EventIngest::new(),
            crate::source::base_ingest_config(media_plane::ts_session::test_support::handshake())
                .with_trunk(crate::source::base_trunk_config()),
        )
    }

    fn open_step(retries: bool) -> SessionStep {
        let mut labels = SessionLabels::new("test", crate::source::default_timeouts());
        if retries {
            labels = labels.session_retries();
        }
        SessionStep::open(
            "http://127.0.0.1:1/test.ts",
            broadcast_client::Config::for_profile(
                broadcast_core::Profile::Server,
                broadcast_client::SourceKind::Auto,
            )
            .into_relay(),
            None,
            labels,
            test_route(),
            false,
        )
        .expect("open")
    }

    fn connect_reason(verdict: &Verdict) -> Option<&str> {
        match verdict {
            Verdict::Failed(MultimuxError::Connect { reason }) => Some(reason),
            _ => None,
        }
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_truncated_finite_body_ending_the_connection_is_a_failure() {
        let mut step = open_step(false);
        let mut driver = test_driver();
        step.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::Finite { expected_bytes: 10 },
            Event::ConnectionLost {
                cause: LossCause::Truncated,
            },
        ]);
        let verdict = step.drain_events(&mut driver).await;
        assert!(
            connect_reason(&verdict).is_some_and(|r| r.contains("truncated transfer")),
            "a finite body that ended early is a truncated transfer"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_reconnect_is_terminal_without_session_retries_and_retried_with_them() {
        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::Status(Status::Stalled {
                stalled: Duration::from_millis(1),
            }),
            Event::ConnectionLost {
                cause: LossCause::Stalled,
            },
        ]);
        assert!(
            connect_reason(&plain.drain_events(&mut driver).await).is_some(),
            "a route that owns reconnection fails the attempt"
        );

        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::ConnectionLost {
                cause: LossCause::Stalled,
            },
            Event::Status(Status::Reconnecting { attempt: 1 }),
        ]);
        assert!(
            !matches!(retrying.drain_events(&mut driver).await, Verdict::Failed(_)),
            "a segmented source retries the reconnect itself"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_not_found_answer_is_terminal_without_session_retries_only() {
        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::Status(Status::NotFound)]);
        assert!(matches!(
            plain.drain_events(&mut driver).await,
            Verdict::Failed(_)
        ));

        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([Event::Status(Status::NotFound)]);
        assert!(
            !matches!(retrying.drain_events(&mut driver).await, Verdict::Failed(_)),
            "a segmented source treats a missing resource as its own retry"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_forbidden_answer_is_auth_with_retries_and_connect_without() {
        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([Event::Forbidden {
            status: http::StatusCode::FORBIDDEN,
        }]);
        assert!(matches!(
            retrying.drain_events(&mut driver).await,
            Verdict::Failed(MultimuxError::Auth(_))
        ));

        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::Forbidden {
            status: http::StatusCode::FORBIDDEN,
        }]);
        assert!(matches!(
            plain.drain_events(&mut driver).await,
            Verdict::Failed(MultimuxError::Connect { .. })
        ));
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_server_refusal_is_terminal_without_session_retries_only() {
        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::ServerRefused {
            status: http::StatusCode::SERVICE_UNAVAILABLE,
            retry_after: None,
            reason: None,
        }]);
        assert!(matches!(
            plain.drain_events(&mut driver).await,
            Verdict::Failed(_)
        ));

        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([Event::ServerRefused {
            status: http::StatusCode::SERVICE_UNAVAILABLE,
            retry_after: None,
            reason: None,
        }]);
        assert!(
            !matches!(retrying.drain_events(&mut driver).await, Verdict::Failed(_)),
            "the session applies the retry delay itself"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_connection_ending_error_fails_the_attempt_and_a_recoverable_one_does_not() {
        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::Error {
            kind: ErrorKind::SrtPeerIdle,
            fatal: false,
        }]);
        assert!(
            connect_reason(&plain.drain_events(&mut driver).await).is_some(),
            "an error that ended the connection is a failed attempt"
        );

        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::Error {
            kind: ErrorKind::BadKey,
            fatal: false,
        }]);
        assert!(
            !matches!(plain.drain_events(&mut driver).await, Verdict::Failed(_)),
            "a recoverable error does not end the attempt"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_permanent_error_fails_a_retrying_attempt_and_a_recoverable_one_does_not() {
        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([Event::Error {
            kind: ErrorKind::DecryptFailed,
            fatal: false,
        }]);
        assert!(matches!(
            retrying.drain_events(&mut driver).await,
            Verdict::Failed(MultimuxError::Session { .. })
        ));

        let mut driver = test_driver();
        let mut retrying = open_step(true);
        retrying.inject_events([Event::Error {
            kind: ErrorKind::BadKey,
            fatal: false,
        }]);
        assert!(
            !matches!(retrying.drain_events(&mut driver).await, Verdict::Failed(_)),
            "a retryable error is left to the session"
        );

        let mut driver = test_driver();
        let mut plain = open_step(false);
        plain.inject_events([Event::Error {
            kind: ErrorKind::DecryptFailed,
            fatal: false,
        }]);
        assert!(
            !matches!(plain.drain_events(&mut driver).await, Verdict::Failed(_)),
            "a route that owns reconnection does not pre-empt the session's permanent classification"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn the_drain_counter_counts_every_event() {
        let mut step = open_step(false);
        let mut driver = test_driver();
        step.inject_events([
            Event::Status(Status::Stalled {
                stalled: Duration::from_millis(1),
            }),
            Event::Status(Status::Ended),
            Event::Discontinuity,
        ]);
        let _ = step.drain_events(&mut driver).await;
        assert_eq!(step.events_drained, 3);
    }

    #[tokio::test]
    async fn dropping_the_step_aborts_outstanding_tasks() {
        let mut step = open_step(false);
        let (held, released) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        step.requests.insert(ConnId::new(9), task);
        drop(step);
        let joined = tokio::time::timeout(Duration::from_secs(5), released).await;
        assert!(
            matches!(joined, Ok(Err(_))),
            "dropping the host must abort the connection tasks it owns"
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_failed_connection_records_the_transport_error_the_reconnect_reports() {
        let mut step = open_step(false);
        step.fail_connection(ConnId::new(1), "boom".to_string());
        let mut driver = test_driver();
        step.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::ConnectionLost {
                cause: LossCause::Transport,
            },
        ]);
        let verdict = step.drain_events(&mut driver).await;
        assert!(
            connect_reason(&verdict).is_some_and(|r| r.contains("boom")),
            "the recorded transport error is the reconnect's reason"
        );
    }

    #[tokio::test]
    async fn a_closed_datagram_connection_has_let_its_port_go_when_the_next_bind_comes() {
        let mut step = open_step(false);
        let bind = |conn, addr| Action::UdpBind {
            conn,
            addr,
            options: broadcast_net::net::UdpOptions::new(),
        };
        let any = "127.0.0.1:0".parse().expect("address");
        step.perform(bind(ConnId::new(1), any))
            .await
            .expect("first bind");
        let addr = step.sockets[&ConnId::new(1)].local_addr().expect("addr");
        step.perform(Action::Close {
            conn: ConnId::new(1),
        })
        .await
        .expect("close");
        step.perform(bind(ConnId::new(2), addr))
            .await
            .expect("the port is free as soon as the close is performed");
    }

    #[tokio::test]
    async fn a_datagram_connection_whose_reader_ended_has_let_its_port_go_when_the_next_bind_comes()
    {
        let mut step = open_step(false);
        let bind = |conn, addr| Action::UdpBind {
            conn,
            addr,
            options: broadcast_net::net::UdpOptions::new(),
        };
        let any = "127.0.0.1:0".parse().expect("address");
        step.perform(bind(ConnId::new(1), any))
            .await
            .expect("first bind");
        let addr = step.sockets[&ConnId::new(1)].local_addr().expect("addr");
        step.apply(Message::Closed {
            conn: ConnId::new(1),
            error: Some("socket error".to_string()),
        })
        .await;
        step.perform(bind(ConnId::new(2), addr))
            .await
            .expect("the port is free as soon as the reader's end is taken");
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    /// A connected datagram socket whose peer port is closed, and the connection it is
    /// registered as on `step`.
    async fn refused_socket(step: &mut SessionStep) -> (ConnId, std::sync::Arc<UdpSocket>) {
        let gone = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let peer = gone.local_addr().expect("addr");
        drop(gone);
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        socket.connect(peer).await.expect("connect");
        let conn = ConnId::new(7);
        let socket = std::sync::Arc::new(socket);
        step.sockets.insert(conn, std::sync::Arc::clone(&socket));
        (conn, socket)
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    /// Sends datagrams on `conn` through the host until the closed port's ICMP report makes one
    /// fail, as a caller's keep-alive or ACK does after the peer has left.
    async fn send_until_refused(step: &mut SessionStep, conn: ConnId) {
        for _ in 0..100 {
            step.perform(Action::Send {
                conn,
                bytes: vec![0; 16],
            })
            .await
            .expect("a send is performed");
            if step.datagram_errors.contains_key(&conn) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("a datagram send to a closed port was never refused");
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_refused_send_on_a_connection_the_session_then_closes_cleanly_is_a_clean_end() {
        let mut step = open_step(false);
        let (conn, _socket) = refused_socket(&mut step).await;
        send_until_refused(&mut step, conn).await;
        step.perform(Action::Close { conn })
            .await
            .expect("the close is performed");
        step.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::ConnectionLost {
                cause: LossCause::Ended,
            },
        ]);
        let verdict = step.drain_events(&mut test_driver()).await;
        assert!(
            matches!(verdict, Verdict::Ended),
            "the peer's clean shutdown ends the attempt cleanly, got {:?}",
            connect_reason(&verdict)
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_refused_send_on_a_live_connection_fails_the_reconnect() {
        let mut step = open_step(false);
        let (conn, _socket) = refused_socket(&mut step).await;
        send_until_refused(&mut step, conn).await;
        step.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::ConnectionLost {
                cause: LossCause::Ended,
            },
        ]);
        let verdict = step.drain_events(&mut test_driver()).await;
        assert!(
            connect_reason(&verdict).is_some_and(|r| r.contains("refused")),
            "a refused send the session did not close past is the reconnect's reason, got {:?}",
            connect_reason(&verdict)
        );
    }

    /// A datagram connection whose peer port is closed, read by the host's own receive task,
    /// and the first message that task sends: the refused read a datagram to the closed port
    /// provokes. Returns the connection, that message and the closed peer address.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    async fn refused_read(step: &mut SessionStep) -> (ConnId, Message, std::net::SocketAddr) {
        let (conn, socket) = refused_socket(step).await;
        let peer = socket.peer_addr().expect("peer");
        step.sockets.remove(&conn);
        step.register_socket(conn, std::sync::Arc::into_inner(socket).expect("one owner"));
        let message = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(socket) = step.sockets.get(&conn) {
                    let _ = socket.send(&[0; 16]).await;
                }
                if let Ok(Some(message)) =
                    tokio::time::timeout(Duration::from_millis(5), step.rx.recv()).await
                {
                    return message;
                }
            }
        })
        .await
        .expect("the receive task reports the refused read");
        assert!(
            matches!(&message, Message::Refused { conn: read, .. } if *read == conn),
            "the receive task reports the refusal and keeps the connection open"
        );
        (conn, message, peer)
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    async fn verdict_after_reconnect(step: &mut SessionStep) -> Verdict {
        step.inject_events([
            Event::Tracks(vec![spec(1, false)]),
            Event::ConnectionLost {
                cause: LossCause::Ended,
            },
        ]);
        step.drain_events(&mut test_driver()).await
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_refused_read_before_the_sessions_clean_close_is_a_clean_end() {
        let mut step = open_step(false);
        let (conn, message, _) = refused_read(&mut step).await;
        step.apply(message).await;
        step.perform(Action::Close { conn })
            .await
            .expect("the close is performed");
        let verdict = verdict_after_reconnect(&mut step).await;
        assert!(
            matches!(verdict, Verdict::Ended),
            "the peer's clean shutdown ends the attempt cleanly, got {:?}",
            connect_reason(&verdict)
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_refused_read_after_the_sessions_clean_close_is_ignored() {
        let mut step = open_step(false);
        let (conn, message, _) = refused_read(&mut step).await;
        step.perform(Action::Close { conn })
            .await
            .expect("the close is performed");
        assert!(
            !step.sockets.contains_key(&conn) && !step.requests.contains_key(&conn),
            "the session's close deregisters the connection before its refused read is applied"
        );
        step.apply(message).await;
        let verdict = verdict_after_reconnect(&mut step).await;
        assert!(
            matches!(verdict, Verdict::Ended),
            "a read error on a closed connection is not the attempt's, got {:?}",
            connect_reason(&verdict)
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_refused_read_without_a_clean_end_fails_the_reconnect() {
        let mut step = open_step(false);
        let (_, message, _) = refused_read(&mut step).await;
        step.apply(message).await;
        let verdict = verdict_after_reconnect(&mut step).await;
        assert!(
            connect_reason(&verdict).is_some_and(|r| r.contains("refused")),
            "a refused read is a failed attempt the supervisor reconnects, got {:?}",
            connect_reason(&verdict)
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_datagram_after_a_refused_read_is_still_received() {
        let mut step = open_step(false);
        let (conn, _, peer) = refused_read(&mut step).await;
        let back = UdpSocket::bind(peer).await.expect("rebind the peer port");
        let local = step
            .sockets
            .get(&conn)
            .expect("live")
            .local_addr()
            .expect("addr");
        back.send_to(b"shutdown", local).await.expect("send");
        let message = tokio::time::timeout(Duration::from_secs(5), step.rx.recv())
            .await
            .expect("the receive task kept reading")
            .expect("a message");
        assert!(
            matches!(&message, Message::Data { bytes, .. } if bytes == b"shutdown"),
            "the datagram queued behind a refused read reaches the session"
        );
    }

    /// #4975: a peer that refused one datagram and then answers on the same connection was only
    /// late (a handshake sent before its listener bound), so a reconnect without a `Close` is
    /// not failed for that refusal.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn a_datagram_received_after_a_refusal_clears_it() {
        let mut step = open_step(false);
        let (conn, refused, peer) = refused_read(&mut step).await;
        step.apply(refused).await;
        assert!(
            step.datagram_errors.contains_key(&conn),
            "the refusal is held"
        );
        let back = UdpSocket::bind(peer).await.expect("rebind the peer port");
        let local = step
            .sockets
            .get(&conn)
            .expect("live")
            .local_addr()
            .expect("addr");
        back.send_to(b"answer", local).await.expect("send");
        let message = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match step.rx.recv().await {
                    Some(message @ Message::Data { .. }) => return message,
                    Some(_) => {}
                    None => panic!("the receive task ended"),
                }
            }
        })
        .await
        .expect("the peer's answer is received");
        step.apply(message).await;
        let verdict = verdict_after_reconnect(&mut step).await;
        assert!(
            matches!(verdict, Verdict::Ended),
            "a refusal the peer answered past is not the attempt's failure, got {:?}",
            connect_reason(&verdict)
        );
    }

    #[test]
    fn a_source_without_new_media_is_reported_once_and_once_when_it_goes_on() {
        let limit = Duration::from_secs(30);
        let secs = |s: u64| s * 1_000_000;
        let mut watch = MediaWatch::default();
        assert_eq!(watch.on_media(secs(1)), None);
        assert_eq!(watch.check(secs(31), limit), None);
        assert_eq!(watch.check(secs(32), limit), Some(MediaChange::Stopped));
        assert_eq!(watch.check(secs(33), limit), None);
        let resumed = MediaChange::Resumed(Duration::from_secs(60));
        assert_eq!(watch.on_media(secs(61)), Some(resumed));
        assert_eq!(watch.on_media(secs(62)), None);
        assert_eq!(watch.check(secs(63), limit), None);
    }

    #[tokio::test]
    async fn apply_reports_whether_the_payload_advanced() {
        let mut step = open_step(false);
        let conn = loop {
            match step.session.poll(stage::Instant::ZERO) {
                Some(Action::HttpRequest { conn, .. }) => break conn,
                Some(_) => {}
                None => panic!("the session issued no request"),
            }
        };
        assert!(
            !step
                .apply(Message::Response {
                    conn,
                    status: http::StatusCode::OK,
                    headers: http::HeaderMap::new(),
                })
                .await,
            "a response head is not payload"
        );
        assert!(
            !step
                .apply(Message::Data {
                    conn: ConnId::new(4242),
                    bytes: vec![0x47; 10],
                })
                .await,
            "data for a connection the session does not know advances nothing"
        );
        assert!(
            step.apply(Message::Data {
                conn,
                bytes: vec![0x47; 10],
            })
            .await,
            "accepted body bytes advance the payload counter"
        );
    }

    #[tokio::test]
    async fn the_session_socket_options_are_ored_onto_the_route_options() {
        let mut config = broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .into_relay();
        config.kind = broadcast_client::SourceKind::Udp;
        config.udp.options.reuse_address = false;
        config.udp.options.reuse_port = false;
        let step = SessionStep::open(
            "udp://127.0.0.1:58000",
            config,
            None,
            SessionLabels::new("udp", crate::source::default_timeouts()),
            test_route(),
            false,
        )
        .expect("open");
        let mut step = step.with_udp(UdpHost {
            prebound: None,
            options: broadcast_net::net::UdpOptions::new()
                .with_reuse_address(true)
                .with_reuse_port(true),
        });
        step.perform_actions().await.expect("bind");
        let socket = step.sockets.values().next().expect("a bound socket");
        let sock = socket2::SockRef::from(socket.as_ref());
        assert!(
            sock.reuse_address().expect("reuse_address"),
            "the route's SO_REUSEADDR must survive a session that left it unset"
        );
        assert!(
            sock.reuse_port().expect("reuse_port"),
            "the route's SO_REUSEPORT must survive a session that left it unset"
        );
    }

    struct ManualClock(std::sync::atomic::AtomicU64);

    impl ManualClock {
        fn new(us: u64) -> Self {
            Self(std::sync::atomic::AtomicU64::new(us))
        }
        fn set(&self, us: u64) {
            self.0.store(us, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl HostClock for ManualClock {
        fn mono_us(&self) -> u64 {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn unix_us(&self) -> u64 {
            0
        }
    }

    #[tokio::test]
    async fn the_wall_clock_is_re_read_only_when_the_resync_is_due() {
        let clock = std::sync::Arc::new(ManualClock::new(1_000));
        let mut step = open_step(false)
            .with_clock(clock.clone())
            .with_clock_resync(Some(Duration::from_micros(5_000)));
        assert_eq!(step.next_anchor_us, 6_000);
        let mut driver = test_driver();

        clock.set(3_000);
        let _ = step.step(&mut driver, Duration::ZERO).await;
        assert_eq!(step.next_anchor_us, 6_000, "not due yet");

        clock.set(6_000);
        let _ = step.step(&mut driver, Duration::ZERO).await;
        assert_eq!(step.next_anchor_us, 11_000, "due at the deadline");
    }

    #[tokio::test]
    async fn a_wake_that_passed_between_the_poll_and_the_clock_read_is_not_forgotten() {
        let clock = std::sync::Arc::new(ManualClock::new(0));
        let mut step = open_step(false).with_clock(clock.clone());
        let window = Duration::from_secs(3);

        step.polled_at = 1_000;
        step.wakes.insert(3_000);
        assert_eq!(
            step.wait_for_wake(5_000, window),
            Duration::ZERO,
            "a wake after the last poll and before now is due at once, not dropped"
        );
        assert!(
            step.wakes.contains(&3_000),
            "and it stays owed until polled"
        );

        step.polled_at = 5_000;
        assert_eq!(
            step.wait_for_wake(5_000, window),
            window,
            "once the session was polled past it the wake is spent"
        );
        assert!(step.wakes.is_empty());
    }

    #[tokio::test]
    async fn a_wake_between_two_microseconds_is_owed_until_a_poll_at_or_after_it() {
        let clock = std::sync::Arc::new(ManualClock::new(0));
        let mut step = open_step(false).with_clock(clock);
        let window = Duration::from_secs(3);
        step.perform(Action::WakeAt(stage::Instant::from_nanos(3_000_001)))
            .await
            .expect("a wake is performed");

        step.polled_at = 3_000;
        assert_eq!(
            step.wait_for_wake(3_000, window),
            Duration::from_micros(1),
            "a poll 1 ns before the deadline does not spend its wake"
        );
        step.polled_at = 3_001;
        assert_eq!(step.wait_for_wake(3_001, window), window);
    }

    #[tokio::test]
    async fn a_response_yields_idle_and_advanced_payload_yields_received() {
        let mut step = open_step(false);
        let mut driver = test_driver();
        step.perform_actions().await.expect("request");
        let conn = *step.requests.keys().next().expect("a pending request");

        step.tx
            .send(Message::Response {
                conn,
                status: http::StatusCode::OK,
                headers: http::HeaderMap::new(),
            })
            .await
            .expect("queue a response");
        let outcome = step.step(&mut driver, Duration::from_millis(5)).await;
        assert!(
            matches!(outcome, StepOutcome::Idle),
            "a message that advanced no payload is idle"
        );

        step.tx
            .send(Message::Data {
                conn,
                bytes: vec![0x47; 10],
            })
            .await
            .expect("queue data");
        let outcome = step.step(&mut driver, Duration::from_millis(5)).await;
        assert!(
            matches!(outcome, StepOutcome::Received),
            "accepted body bytes are received"
        );
    }

    #[tokio::test]
    async fn a_large_read_is_delivered_whole() {
        use tokio::io::AsyncWriteExt as _;

        let (client, mut server) = tokio::io::duplex(8192);
        let (tx, mut rx) = mpsc::channel(4);
        let task = tokio::spawn(read_stream(Box::new(client), ConnId::new(1), tx));
        let payload = vec![0xAB; 2_000];
        server.write_all(&payload).await.expect("write");
        match rx.recv().await.expect("a message") {
            Message::Data { bytes, .. } => {
                assert_eq!(bytes.len(), 2_000, "the read buffer must hold a whole read")
            }
            _ => panic!("expected data"),
        }
        drop(server);
        let _ = rx.recv().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the read loop ends at EOF");
    }

    #[tokio::test]
    async fn a_closed_read_stops_the_loop() {
        let (client, server) = tokio::io::duplex(64);
        drop(server);
        let (tx, mut rx) = mpsc::channel(1);
        let task = tokio::spawn(read_stream(Box::new(client), ConnId::new(1), tx));
        assert!(matches!(
            rx.recv().await.expect("a message"),
            Message::Closed { error: None, .. }
        ));
        let finished = tokio::time::timeout(Duration::from_secs(5), task).await;
        assert!(
            finished.is_ok(),
            "the read loop must return after delivering the close"
        );
    }

    #[cfg(feature = "tls")]
    #[tokio::test]
    async fn a_failed_tls_handshake_is_an_error() {
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.write_all(b"not a tls server\r\n").await;
                let _ = socket.shutdown().await;
            }
        });
        let result = TlsHost::default()
            .connect(
                "127.0.0.1",
                port,
                true,
                Duration::from_secs(5),
                Duration::from_secs(5),
            )
            .await;
        assert!(
            result.is_err(),
            "a peer that does not speak TLS must fail the handshake"
        );
        let _ = server.await;
    }

    #[cfg(feature = "tls")]
    #[tokio::test]
    async fn a_silent_tls_server_is_given_up_at_the_handshake_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let port = listener.local_addr().expect("addr").port();
        let _held = tokio::spawn(async move {
            let _accepted = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let started = std::time::Instant::now();
        let result = TlsHost::default()
            .connect(
                "127.0.0.1",
                port,
                true,
                Duration::from_secs(30),
                Duration::from_millis(150),
            )
            .await;
        let elapsed = started.elapsed();
        let error = match result {
            Ok(_) => panic!("a server that never answers the handshake is given up"),
            Err(error) => error,
        };
        assert!(
            error.contains("TLS handshake") && error.contains("no response"),
            "the failure names the handshake: {error}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "the handshake timeout (150 ms) bounds it, not the connect timeout (30 s): {elapsed:?}"
        );
    }
}
