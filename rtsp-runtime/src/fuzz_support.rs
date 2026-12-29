//! The server codec driven from a fuzz target: bytes in, requests out, buffer length visible.

use bytes::BytesMut;
use tokio_util::codec::Decoder;

use crate::codec::{ServerCodec, ServerFrame};

/// One server connection's inbound framing.
#[derive(Debug)]
pub struct ServerFraming {
    codec: ServerCodec,
    buffer: BytesMut,
}

impl ServerFraming {
    /// An empty framing bounded by `limits`.
    pub fn new(limits: crate::limits::RtspLimits) -> Self {
        Self {
            codec: ServerCodec::new(limits),
            buffer: BytesMut::new(),
        }
    }

    /// Appends `bytes` and decodes every frame now complete; the count is how many were
    /// taken, the error is the connection's terminal error.
    ///
    /// # Errors
    /// The codec's typed error for a peer that broke a cap or the framing.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<usize, crate::Error> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = 0;
        let mut payload = 0usize;
        while let Some(frame) = self.codec.decode(&mut self.buffer)? {
            frames += 1;
            payload += match frame {
                ServerFrame::Request(bytes) => bytes.len(),
                ServerFrame::Media { channel, data } => usize::from(channel) + data.len(),
            };
        }
        let _ = std::hint::black_box(payload);
        Ok(frames)
    }

    /// Bytes buffered and not yet framed.
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }
}
