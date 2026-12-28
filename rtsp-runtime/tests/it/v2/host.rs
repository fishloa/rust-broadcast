//! The host of a [`Client`] in a test: a clock moved by hand, and what the client wrote, read with
//! `rtsp-types`.

use core::time::Duration;
use std::collections::BTreeMap;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, Event, InterleavedChannels, RangeFormat, RequestId,
    RtpProfile, Rtsp2Limits, Rtsp2Timings, Security, SessionKey, SetupRequest, Startup,
    TransportOffer, TransportSpec,
};
use url::Url;

pub const SERVER: &str = "rtsp://example.com/movie/";

pub fn uri(text: &str) -> Url {
    Url::parse(text).unwrap()
}

pub fn track(number: u8) -> Url {
    uri(&format!("{SERVER}track{number}"))
}

pub fn limits() -> Rtsp2Limits {
    Rtsp2Limits::for_profile(Profile::Device)
}

pub fn config(server: &str) -> ClientConfig {
    ClientConfig::new(&uri(server), limits(), Rtsp2Timings::rfc7826()).unwrap()
}

/// SETUP of an interleaved stream on `first` and the channel above.
pub fn interleaved(first: u8) -> SetupRequest {
    let channels = InterleavedChannels::new(first, first + 1).unwrap();
    let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
    SetupRequest::new(
        TransportOffer::new([spec]).unwrap(),
        AcceptRanges::new([RangeFormat::Npt]).unwrap(),
    )
}

/// A request as the server reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub method: String,
    pub uri: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Sent {
    pub fn read(bytes: &[u8]) -> Self {
        let (message, used) = rtsp_types::Message::<Vec<u8>>::parse(bytes).expect("a request");
        assert_eq!(used, bytes.len(), "one whole message");
        let rtsp_types::Message::Request(request) = message else {
            panic!("not a request: {message:?}");
        };
        assert_eq!(request.version(), rtsp_types::Version::V2_0);
        Self {
            method: <&str>::from(request.method()).to_owned(),
            uri: request
                .request_uri()
                .map_or_else(|| "*".to_owned(), ToString::to_string),
            headers: request
                .headers()
                .map(|(name, value)| (name.to_string(), value.as_str().to_owned()))
                .collect(),
            body: request.into_body(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn cseq(&self) -> u32 {
        self.header("CSeq").expect("CSeq").parse().unwrap()
    }
}

/// An answer of the client to a request of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub version: rtsp_types::Version,
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// What the client wrote, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Request(Sent),
    Reply(Reply),
    Close,
}

impl Written {
    pub fn read(bytes: &[u8]) -> Self {
        let (message, used) = rtsp_types::Message::<Vec<u8>>::parse(bytes).expect("a message");
        assert_eq!(used, bytes.len(), "one whole message");
        match message {
            rtsp_types::Message::Response(response) => Self::Reply(Reply {
                version: response.version(),
                status: u16::from(response.status()),
                headers: response
                    .headers()
                    .map(|(name, value)| (name.to_string(), value.as_str().to_owned()))
                    .collect(),
                body: String::from_utf8(response.into_body()).unwrap(),
            }),
            _ => Self::Request(Sent::read(bytes)),
        }
    }
}

/// A request of the server, with its headers one per line.
pub fn request(method: &str, uri: &str, headers: &str) -> Vec<u8> {
    let mut text = format!("{method} {uri} RTSP/2.0\r\n");
    for line in headers.lines() {
        text.push_str(line.trim_start());
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    text.into_bytes()
}

pub struct Host {
    pub client: Client,
    pub now: Instant,
}

impl Host {
    pub fn new(config: ClientConfig) -> Self {
        Self {
            client: Client::new(config),
            now: Instant::from_millis(1_000),
        }
    }

    pub fn connected() -> Self {
        let mut host = Self::new(config(SERVER));
        host.connect(Security::Plain);
        host
    }

    pub fn connect(&mut self, security: Security) {
        self.client.on_connected(security, self.now).unwrap();
    }

    pub fn wait(&mut self, time: Duration) {
        self.now = self.now.checked_add(time).unwrap();
    }

    pub fn actions(&mut self) -> Vec<Action> {
        let now = self.now;
        core::iter::from_fn(|| self.client.poll(now)).collect()
    }

    /// Everything written since the last call.
    pub fn written(&mut self) -> Vec<Written> {
        let read = |action| match action {
            Action::Send(bytes) => Written::read(&bytes),
            Action::Close => Written::Close,
            other => panic!("{other:?}"),
        };
        self.actions().into_iter().map(read).collect()
    }

    /// The one answer the client gives to `request`, which must be all it writes.
    pub fn reply(&mut self, request: impl AsRef<[u8]>) -> Reply {
        self.receive(request);
        let mut written = self.written();
        assert_eq!(written.len(), 1, "{written:#?}");
        match written.remove(0) {
            Written::Reply(reply) => reply,
            other => panic!("{other:?}"),
        }
    }

    /// The requests written since the last call. Anything else the client wants fails.
    pub fn sent(&mut self) -> Vec<Sent> {
        let read = |action| match action {
            Action::Send(bytes) => Sent::read(&bytes),
            other => panic!("not a write: {other:?}"),
        };
        self.actions().into_iter().map(read).collect()
    }

    pub fn sent_one(&mut self) -> Sent {
        let mut sent = self.sent();
        assert_eq!(sent.len(), 1, "{sent:#?}");
        sent.remove(0)
    }

    pub fn events(&mut self) -> Vec<Event> {
        core::iter::from_fn(|| self.client.next_event()).collect()
    }

    /// The events that are not damage reports.
    pub fn news(&mut self) -> Vec<Event> {
        let mut events = self.events();
        events.retain(|event| !matches!(event, Event::Damage(_)));
        events
    }

    pub fn receive(&mut self, bytes: impl AsRef<[u8]>) {
        self.client.on_data(bytes.as_ref(), self.now).unwrap();
    }

    /// Answers `cseq` with `status` and `headers`, one per line.
    pub fn answer(&mut self, cseq: u32, status: u16, headers: &str) {
        self.receive(answer(cseq, status, headers));
    }

    pub fn setup(&mut self, session: SessionKey, number: u8) -> RequestId {
        self.client
            .setup(session, &track(number), interleaved(2 * number), self.now)
            .unwrap()
    }

    /// A session `id` with `streams` interleaved streams, everything answered and read.
    pub fn ready(&mut self, id: &str, streams: u8) -> SessionKey {
        let session = self.client.open(Startup::Sequential).unwrap();
        for number in 0..streams {
            self.setup(session, number);
            let cseq = self.sent_one().cseq();
            self.answer(cseq, 200, &setup_headers(id, 2 * number));
        }
        self.events();
        session
    }
}

pub fn setup_headers(id: &str, first: u8) -> String {
    format!(
        "Session: {id}\nTransport: RTP/AVP/TCP;unicast;interleaved={first}-{}\n\
         Accept-Ranges: npt\nMedia-Properties: Random-Access, Immutable, Unlimited",
        first + 1
    )
}

pub fn answer(cseq: u32, status: u16, headers: &str) -> Vec<u8> {
    let mut text = format!("RTSP/2.0 {status} Because\r\nCSeq: {cseq}\r\n");
    for line in headers.lines() {
        text.push_str(line);
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    text.into_bytes()
}
