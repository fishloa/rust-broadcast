//! 188-byte TS packet framing as a `tokio_util::codec::Decoder` (W1 SP1.1):
//! a thin adapter over [`mpeg_ts::resync::TsResync`], which owns the sync
//! search, the lock and the loss accounting. `FramedRead` owns the read
//! buffer; this type owns only the `Decoder` plumbing, the RTP-header peel of
//! datagram mode and the mapping of `TsResync`'s counters onto
//! [`ResyncStats`].
//!
//! Both [`SectionStream`](crate::SectionStream) and
//! [`T2miEventStream`](crate::T2miEventStream) use it, so the framing is
//! implemented once (audit #1141 found two drifting copies of the old loop).

use std::collections::VecDeque;
use std::io;
use std::num::NonZeroUsize;

use bytes::{Bytes, BytesMut};
use mpeg_ts::resync::{PacketStride, ResyncConfig, TsResync, Unlocked};
use rtp_packet::payload::mp2t::{self, SyncCheck};
use tokio_util::codec::Decoder;

use crate::ResyncStats;

/// Sync bytes that declare lock: a sync byte and its successor one packet
/// later.
const CONFIRMATIONS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

/// This framer locks on two sync bytes at the 188-byte stride only, and drops
/// at once the bytes that can no longer start a lock.
const CONFIG: ResyncConfig = ResyncConfig::standard()
    .with_confirmations(CONFIRMATIONS)
    .with_strides(&PacketStride::TS_ONLY)
    .with_unlocked(Unlocked::DropUnalignable);

/// Frames a byte stream (or a stream of datagrams) into aligned 188-byte TS
/// packets. `Item` is exactly one packet.
#[derive(Debug)]
pub struct TsDecoder {
    resync: TsResync,
    ready: VecDeque<Bytes>,
    datagram: bool,
    discarded: u64,
}

impl TsDecoder {
    /// Byte-stream mode (file, TCP): alignment carries across reads.
    #[must_use]
    pub fn new() -> Self {
        Self::with_mode(false)
    }

    /// Each buffer handed to `decode_eof` is one independent datagram (UDP):
    /// resync from scratch every time and never carry a partial tail over
    /// (#1036 / W-DS-2).
    #[must_use]
    pub fn datagram() -> Self {
        Self::with_mode(true)
    }

    fn with_mode(datagram: bool) -> Self {
        Self {
            resync: TsResync::new(CONFIG),
            ready: VecDeque::new(),
            datagram,
            discarded: 0,
        }
    }

    /// Resynchronisation counters accumulated so far.
    #[must_use]
    pub fn resync_stats(&self) -> ResyncStats {
        let stats = self.resync.stats();
        ResyncStats {
            resyncs: stats.locks,
            bytes_discarded: self.discarded + self.resync.open_loss_bytes(),
            desyncs: stats.resyncs,
        }
    }

    fn take_losses(&mut self) {
        for loss in self.resync.take_losses() {
            if self.datagram || !loss.truncated_tail {
                self.discarded += loss.dropped_bytes;
            }
        }
    }

    fn queue(&mut self, packets: impl IntoIterator<Item = [u8; mpeg_ts::ts::TS_PACKET_SIZE]>) {
        self.ready
            .extend(packets.into_iter().map(|p| Bytes::copy_from_slice(&p)));
    }

    /// Frame everything in `src` as one datagram: an RTP header (and padding)
    /// around a whole-packet TS payload is peeled off first so the lattice
    /// starts at the payload instead of being hunted for through the header
    /// bytes (#1099 / W-DS-2).
    fn feed_datagram(&mut self, src: &mut BytesMut) {
        if src.is_empty() {
            return;
        }
        let payload = match mp2t::ts_payload(src, SyncCheck::First) {
            Some((off, len)) => &src[off..off + len],
            None => &src[..],
        };
        let packets = self.resync.feed_datagram(payload);
        src.clear();
        self.queue(packets);
        self.take_losses();
    }

    fn feed_stream(&mut self, src: &mut BytesMut) {
        if src.is_empty() {
            return;
        }
        let packets = self.resync.feed(src);
        src.clear();
        self.queue(packets);
        self.take_losses();
    }
}

impl Default for TsDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder for TsDecoder {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if self.datagram {
            self.feed_datagram(src);
        } else {
            self.feed_stream(src);
        }
        Ok(self.ready.pop_front())
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if self.datagram {
            self.feed_datagram(src);
        } else {
            self.feed_stream(src);
            self.resync.finish();
            let tail = self.resync.take_tail_packets();
            self.queue(tail);
            self.take_losses();
        }
        Ok(self.ready.pop_front())
    }
}
