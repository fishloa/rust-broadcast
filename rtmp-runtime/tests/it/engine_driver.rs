//! A small tokio driver of the engine contract, generic over `Connection`, for the RTMP
//! engines: it runs a connection over a `duplex` pipe, feeds whatever the other end wrote,
//! polls what to send, and waits for the next input or the engine's next deadline.

#![cfg(feature = "tokio")]

use std::future::Future;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Sleep, sleep_until};

/// The driver's clock: microseconds since it was made, as `stage::Instant`.
#[derive(Debug, Clone)]
pub struct Clock {
    epoch: tokio::time::Instant,
}

impl Clock {
    pub fn new() -> Self {
        Self {
            epoch: tokio::time::Instant::now(),
        }
    }

    pub fn now(&self) -> Instant {
        Instant::from_micros(
            u64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(u64::MAX),
        )
    }

    pub fn at(&self, at: Instant) -> tokio::time::Instant {
        self.epoch + std::time::Duration::from_micros(at.as_micros())
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs `engine` over `io` until `stop` says so. `on_event` sees every event, in order;
/// `on_idle` runs whenever the engine is waiting for input or a deadline.
///
/// The loop is the one of the contract: events, actions, then wait for input or the next
/// deadline. Returns the bytes written to the peer and the bytes the peer sent.
pub async fn drive<E, F, G, IO>(
    engine: &mut E,
    io: &mut IO,
    clock: &Clock,
    mut stop: F,
    mut on_event: G,
) -> (Vec<u8>, Vec<u8>)
where
    E: Connection,
    E::Bytes: AsRef<[u8]>,
    F: FnMut(&E::Event) -> bool,
    G: FnMut(E::Event),
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let mut written = Vec::new();
    let mut read = Vec::new();
    let mut buf = [0u8; 4096];
    let mut closed = false;
    let mut stopping = false;
    loop {
        while let Some(event) = engine.next_event() {
            let stop_now = stop(&event);
            on_event(event);
            if stop_now {
                stopping = true;
            }
        }
        if stopping {
            return (written, read);
        }
        let mut sent_something = false;
        while let Some(action) = engine.poll(clock.now()) {
            match action {
                Action::Send(bytes) => {
                    let bytes = bytes.as_ref().to_vec();
                    if io.write_all(&bytes).await.is_err() {
                        closed = true;
                        break;
                    }
                    written.extend_from_slice(&bytes);
                    sent_something = true;
                }
                Action::Close => {
                    closed = true;
                    let _ = io.shutdown().await;
                    break;
                }
                _ => {}
            }
        }
        if closed {
            return (written, read);
        }
        let deadline: Option<Sleep> = engine
            .next_deadline()
            .map(|due| sleep_until(clock.at(due)));
        if sent_something {
            continue;
        }
        match deadline {
            Some(sleep) => {
                tokio::select! {
                    biased;
                    read_result = io.read(&mut buf) => match read_result {
                        Ok(0) => {
                            engine.on_closed(clock.now());
                        }
                        Ok(n) => {
                            read.extend_from_slice(&buf[..n]);
                            let _ = engine.on_data(&buf[..n], clock.now());
                        }
                        Err(_) => {
                            engine.on_closed(clock.now());
                        }
                    },
                    () = sleep => {
                        engine.on_deadline(clock.now());
                    }
                }
            }
            None => match io.read(&mut buf).await {
                Ok(0) | Err(_) => {
                    engine.on_closed(clock.now());
                }
                Ok(n) => {
                    read.extend_from_slice(&buf[..n]);
                    let _ = engine.on_data(&buf[..n], clock.now());
                }
            },
        }
    }
}

/// Runs `future` under a deadline that turns a hang into a failure.
pub async fn guarded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(60), future)
        .await
        .expect("the engine driver hung")
}
