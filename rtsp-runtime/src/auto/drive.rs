//! The automatic RTSP client over a real socket: [`AsyncAutoClient`] drives an [`AutoClient`] over
//! [`broadcast_net::driver::Driver`], which also serves the engine's deadlines. The caller's
//! connect function is called again after an `again` (in 1.0).

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;

use broadcast_core::stage::Instant;
use broadcast_net::connection::Connection;
use broadcast_net::driver::{Driver, DriverConfig, DriverError};
use tokio::io::{AsyncRead, AsyncWrite};

use super::version::{RtspVersion, RtspVersionReason};
use super::{AutoAnswer, AutoClient, AutoConfig, AutoError, AutoEvent, KnownServers};

/// What the caller gives to make a connection: a future of the stream.
pub type Dial<S> =
    Box<dyn Fn() -> Pin<Box<dyn Future<Output = std::io::Result<S>> + Send>> + Send + Sync>;

/// The reason a call of [`AsyncAutoClient`] failed.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    /// The client could not be made.
    #[error(transparent)]
    Client(#[from] AutoError),
    /// The transport failed or the write made no progress.
    #[error(transparent)]
    Driver(#[from] DriverError),
    /// The request could not be sent.
    #[error("the request `{0}` could not be sent")]
    NotSent(&'static str),
    /// The connection ended before the request could be sent or answered.
    #[error("the connection ended")]
    ConnectionEnded,
}

async fn dial<S: AsyncRead + AsyncWrite + Unpin>(dial: &Dial<S>) -> Result<S, DriveError> {
    dial()
        .await
        .map_err(|e| DriveError::Driver(DriverError::Io(e)))
}

/// One RTSP connection that chooses the version, over a real socket.
pub struct AsyncAutoClient<S> {
    driver: Driver<S, AutoClient>,
    config: AutoConfig,
    dial: Dial<S>,
    known: KnownServers,
    events: VecDeque<AutoEvent>,
    over: bool,
    confirms_v1: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> AsyncAutoClient<S> {
    /// Opens one connection with `connect` and starts `config`'s client on it.
    pub async fn connect(config: AutoConfig, connect: Dial<S>) -> Result<Self, DriveError> {
        let stream = dial(&connect).await?;
        let mut engine = AutoClient::new(config.clone(), Instant::ZERO)?;
        engine.on_connected(Instant::ZERO)?;
        let mut client = Self {
            driver: Driver::new(
                stream,
                engine,
                DriverConfig::for_profile(crate::io::PROFILE),
            ),
            config,
            dial: connect,
            known: KnownServers::new(1),
            events: VecDeque::new(),
            over: false,
            confirms_v1: false,
        };
        client.absorb();
        client.flush().await?;
        Ok(client)
    }

    fn absorb(&mut self) {
        while let Some(event) = self.driver.engine_mut().next_event() {
            let server = self.config.server.clone();
            self.known.learn(&server, &event);
            self.confirms_v1 |= matches!(
                &event,
                AutoEvent::VersionChosen(c) if matches!(c.reason, RtspVersionReason::NoAnswer(_))
            );
            if matches!(event, AutoEvent::Media(_)) && std::mem::take(&mut self.confirms_v1) {
                self.known.remember(&server, RtspVersion::V1);
            }
            self.over |= matches!(event, AutoEvent::Disconnected { .. });
            self.events.push_back(event);
        }
    }

    async fn flush(&mut self) -> Result<(), DriveError> {
        loop {
            self.driver.poll_now();
            self.absorb();
            if self.driver.queued() + self.driver.engine().queued() == 0 {
                return Ok(());
            }
            self.driver.flush().await.map_err(DriveError::Driver)?;
            if self.driver.is_over() {
                self.absorb();
                return Ok(());
            }
        }
    }

    async fn step(&mut self) -> Result<(), DriveError> {
        self.driver.step().await.map_err(DriveError::Driver)?;
        self.absorb();
        self.flush().await
    }

    async fn reconnect(&mut self, reason: RtspVersionReason) -> Result<(), DriveError> {
        let stream = dial(&self.dial).await?;
        self.events.clear();
        self.over = false;
        self.confirms_v1 = false;
        let config = AutoConfig {
            again: Some(reason),
            known: self.known.get(&self.config.server),
            ..self.config.clone()
        };
        let mut engine = AutoClient::new(config, Instant::ZERO)?;
        engine.on_connected(Instant::ZERO)?;
        self.driver = Driver::new(
            stream,
            engine,
            DriverConfig::for_profile(crate::io::PROFILE),
        );
        self.absorb();
        self.flush().await
    }

    async fn call(
        &mut self,
        what: &'static str,
        uri: &str,
        send: impl FnOnce(&mut AutoClient, &str, Instant) -> bool,
    ) -> Result<Box<AutoAnswer>, DriveError> {
        while self.driver.engine().host_describes().is_none() {
            if let Some(reason) = self.take_again() {
                self.reconnect(reason).await?;
            } else if self.over || self.driver.is_over() {
                return Err(DriveError::ConnectionEnded);
            } else {
                self.step().await?;
            }
        }
        let now = self.driver.now();
        let host_sends = self.driver.engine().host_describes() == Some(true);
        if (host_sends || what != "DESCRIBE") && !send(self.driver.engine_mut(), uri, now) {
            return Err(DriveError::NotSent(what));
        }
        self.absorb();
        self.flush().await?;
        self.answer().await
    }

    /// Whether the connection plays in RTSP 2.0.
    pub fn is_2_0(&self) -> bool {
        self.driver.engine().is_2_0()
    }

    /// Sends `DESCRIBE` for `uri` and waits for its answer.
    pub async fn describe(&mut self, uri: &str) -> Result<Box<AutoAnswer>, DriveError> {
        self.call("DESCRIBE", uri, AutoClient::describe).await
    }

    /// Sends `SETUP` for `uri` with the transport `transport`, offering `channels`.
    pub async fn setup(
        &mut self,
        uri: &str,
        transport: &crate::Transport,
        channels: (u8, u8),
    ) -> Result<Box<AutoAnswer>, DriveError> {
        let send = |c: &mut AutoClient, u: &str, now: Instant| c.setup(u, transport, channels, now);
        self.call("SETUP", uri, send).await
    }

    /// Sends `PLAY` for `uri` and waits for its answer.
    pub async fn play(&mut self, uri: &str) -> Result<Box<AutoAnswer>, DriveError> {
        self.call("PLAY", uri, AutoClient::play).await
    }

    /// Ends the connection with a `TEARDOWN` for the aggregate URI.
    pub async fn teardown(&mut self, uri: &str, aggregate: &url::Url) -> Result<(), DriveError> {
        let now = self.driver.now();
        let _ = self.driver.engine_mut().teardown(uri, aggregate, now);
        self.flush().await?;
        let bound = DriverConfig::for_profile(crate::io::PROFILE).write;
        let _ = broadcast_net::driver::close_gracefully(self.driver.stream_mut(), bound).await;
        Ok(())
    }

    fn take_answer(&mut self) -> Option<Box<AutoAnswer>> {
        let at = self
            .events
            .iter()
            .position(|e| matches!(e, AutoEvent::Answer(_)))?;
        if let Some(AutoEvent::Answer(answer)) = self.events.remove(at) {
            self.events.retain(|e| !matches!(e, AutoEvent::Answer(_)));
            return Some(answer);
        }
        None
    }

    async fn answer(&mut self) -> Result<Box<AutoAnswer>, DriveError> {
        loop {
            if let Some(answer) = self.take_answer() {
                return Ok(answer);
            }
            if let Some(reason) = self.take_again() {
                self.reconnect(reason).await?;
                continue;
            }
            if self.over || self.driver.is_over() {
                return Err(DriveError::ConnectionEnded);
            }
            self.step().await?;
        }
    }

    fn take_again(&mut self) -> Option<RtspVersionReason> {
        let mut reason = None;
        self.events.retain_mut(|e| match e {
            AutoEvent::Disconnected { again, .. } => {
                reason = *again;
                false
            }
            _ => true,
        });
        reason
    }

    /// The next event of the connection, `None` when it is over for good. After a `Disconnected`
    /// with `again` it connects once more with the caller's function.
    ///
    /// Dropping the future loses nothing: the driver's step keeps its unwritten bytes, and the
    /// events it read are in the client before any later wait.
    pub async fn next_event(&mut self) -> Result<Option<AutoEvent>, DriveError> {
        loop {
            if let Some(event) = self.events.pop_front() {
                if let AutoEvent::Disconnected {
                    again: Some(reason),
                    ..
                } = event
                {
                    self.reconnect(reason).await?;
                }
                return Ok(Some(event));
            }
            if self.over {
                return Ok(None);
            }
            self.step().await?;
        }
    }
}
