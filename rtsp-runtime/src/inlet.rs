//! The receive buffer of one client connection over the shared [`Framer`]: received bytes go in,
//! messages, `$` frames and runs of junk come out, for the client of either RTSP version.

use broadcast_core::range::ByteRange;
use rtsp_types::Message;

use crate::error::{Error, MessageKind, MessageParseError, Result};
use crate::framer::{Framer, Inbound, Side, Step};
use crate::interleaved::InterleavedFrame;
use crate::limits::RtspLimits;
#[cfg(feature = "rtsp2")]
use crate::{framer::Versions, start_version::StartVersion};

type Body = Vec<u8>;

/// Received bytes that are not used yet. Used ones leave the front only once they outnumber the
/// rest, and a rewritten head grows into them, so the work stays proportional to what was received
/// however small the messages are. `Debug` prints only how many there are.
#[derive(Default)]
pub(crate) struct Backlog {
    bytes: Vec<u8>,
    used: usize,
    #[cfg(test)]
    moved: usize,
}

impl core::fmt::Debug for Backlog {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} bytes", self.len())
    }
}

impl Backlog {
    pub(crate) fn len(&self) -> usize {
        self.bytes.len() - self.used
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    pub(crate) fn take(&mut self, count: usize) {
        self.used += count;
        if self.used >= self.len() {
            #[cfg(test)]
            {
                self.moved += self.len();
            }
            self.bytes.drain(..self.used);
            self.used = 0;
        }
    }

    /// Takes `cuts` out, which are in order and do not overlap. The work is that of moving what is
    /// behind the first of them once.
    #[cfg(feature = "rtsp2")]
    pub(crate) fn cut(&mut self, cuts: &[core::ops::Range<usize>]) {
        let Some(first) = cuts.first() else {
            return;
        };
        let mut kept = self.used + first.start;
        let ends = cuts.iter().skip(1).map(|next| next.start);
        for (cut, end) in cuts.iter().zip(ends.chain([self.len()])) {
            let rest = self.used + cut.end..self.used + end;
            let count = rest.len();
            self.bytes.copy_within(rest, kept);
            kept += count;
        }
        self.bytes.truncate(kept);
    }
}

impl Inbound for Backlog {
    fn as_slice(&self) -> &[u8] {
        &self.bytes[self.used..]
    }

    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>) {
        let start = self.used + at;
        let end = start + old_len;
        match end.checked_sub(canonical.len()) {
            Some(new_start) if at == 0 && new_start <= start => {
                self.bytes[new_start..end].copy_from_slice(&canonical);
                self.used = new_start;
            }
            _ => {
                #[cfg(test)]
                {
                    self.moved += self.bytes.len() - start;
                }
                self.bytes.splice(start..end, canonical);
            }
        }
    }
}

/// One thing found in the received bytes.
#[derive(Debug)]
pub(crate) enum Inflow {
    /// Bytes that are not the start of anything, by their place in the stream.
    Junk(ByteRange),
    Media(InterleavedFrame),
    Message(Message<Body>),
}

#[derive(Debug)]
pub(crate) struct Inlet {
    framer: Framer,
    backlog: Backlog,
    /// Bytes of the stream before the backlog, as they were received.
    offset: u64,
    /// What ended the run of junk that was handed out first.
    held: Option<Inflow>,
    /// The caller's cap on what is held, and so on one message or frame.
    max_inbound_bytes: usize,
}

fn wide(count: usize) -> u64 {
    count as u64
}

impl Inlet {
    pub(crate) fn new(limits: &RtspLimits) -> Self {
        Self {
            framer: Framer::new(Side::Client, limits),
            backlog: Backlog::default(),
            offset: 0,
            held: None,
            max_inbound_bytes: limits.max_inbound_bytes,
        }
    }

    /// A reader that takes more version numbers than the codec.
    #[cfg(feature = "rtsp2")]
    pub(crate) fn with_versions(mut self, versions: Versions) -> Self {
        self.framer = self.framer.with_versions(versions);
        self
    }

    /// The version of the last message, as it was received.
    #[cfg(feature = "rtsp2")]
    pub(crate) fn version(&self) -> Option<StartVersion> {
        self.framer.version()
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        self.backlog.push(data);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.backlog.len() == 0
    }

    /// Bytes of the stream that messages, frames and junk have used, as they were received.
    #[cfg(feature = "rtsp2")]
    pub(crate) fn consumed(&self) -> u64 {
        self.offset
    }

    /// Refuses a backlog over the cap once [`next`](Self::next) has nothing more to give.
    pub(crate) fn check_backlog(&self) -> Result<()> {
        self.within_cap(self.backlog.len())
    }

    fn within_cap(&self, buffered: usize) -> Result<()> {
        let limit = self.max_inbound_bytes;
        if buffered <= limit {
            return Ok(());
        }
        Err(Error::MessageParse {
            what: MessageKind::Response,
            source: MessageParseError::Buffered { buffered, limit },
        })
    }

    /// One step of the framer. A message or a frame over the cap is refused although it is whole,
    /// since it would be if it had come in two pieces.
    fn step(&mut self) -> Result<Step> {
        let step = self.framer.step(&mut self.backlog, 0)?;
        if let Step::Media { consumed, .. } | Step::Message { consumed, .. } = &step {
            self.within_cap(*consumed)?;
        }
        Ok(step)
    }

    fn take(&mut self, count: usize, received: usize) {
        self.backlog.take(count);
        self.offset = self.offset.saturating_add(wide(received));
    }

    /// The next thing in the received bytes, `None` until more arrive. A run of junk is one item, as
    /// far as it has been received.
    pub(crate) fn next(&mut self) -> Result<Option<Inflow>> {
        if let Some(held) = self.held.take() {
            return Ok(Some(held));
        }
        let mut junk: Option<ByteRange> = None;
        let found = loop {
            match self.step() {
                Ok(Step::Junk { len }) => {
                    let (start, run) = junk.map_or((self.offset, 0), |j| (j.offset(), j.len()));
                    junk = Some(ByteRange::new(start, run.saturating_add(wide(len))));
                    self.take(len, len);
                }
                Ok(Step::Blank(len)) => self.take(len, len),
                Ok(Step::Need) => break None,
                Ok(Step::Media { frame, consumed }) => {
                    self.take(consumed, consumed);
                    break Some(Inflow::Media(frame));
                }
                Ok(Step::Message {
                    message,
                    consumed,
                    received,
                }) => {
                    self.take(consumed, received);
                    break Some(Inflow::Message(message));
                }
                // A failure takes nothing from the backlog, so the next call meets it again.
                Err(_) if junk.is_some() => break None,
                Err(error) => return Err(error),
            }
        };
        match junk {
            Some(junk) => {
                self.held = found;
                Ok(Some(Inflow::Junk(junk)))
            }
            None => Ok(found),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGES: usize = 20_000;

    fn messages(wire: &[u8]) -> (Inlet, usize) {
        let mut inlet = Inlet::new(&crate::test_support::limits());
        inlet.push(wire);
        let mut count = 0;
        while let Some(inflow) = inlet.next().expect("well formed") {
            assert!(matches!(inflow, Inflow::Message(_)));
            count += 1;
        }
        (inlet, count)
    }

    #[test]
    fn many_small_messages_in_one_read_move_each_byte_a_bounded_number_of_times() {
        for end in ["\n", "\r\n"] {
            let one = format!("RTSP/1.0 200 OK{end}CSeq: 1{end}{end}");
            let wire = one.repeat(MESSAGES);
            let (inlet, count) = messages(wire.as_bytes());
            assert_eq!(count, MESSAGES);
            assert!(inlet.is_empty());
            assert_eq!(
                inlet.offset,
                wide(wire.len()),
                "offsets count received bytes"
            );
            assert!(
                inlet.backlog.moved <= 3 * wire.len(),
                "{} bytes moved for {} received",
                inlet.backlog.moved,
                wire.len()
            );
        }
    }

    #[test]
    fn a_rewritten_head_keeps_the_body_and_what_follows() {
        let wire = b"RTSP/1.0 200 OK\nCSeq: 1\nContent-Length: 3\n\na\nbRTSP/1.0 200 OK\nCSeq: 2\nX-A: 1\nX-B: 2\nX-C: 3\n\n";
        let mut inlet = Inlet::new(&crate::test_support::limits());
        let mut seen = Vec::new();
        for byte in wire {
            inlet.push(&[*byte]);
            while let Some(inflow) = inlet.next().expect("well formed") {
                let Inflow::Message(Message::Response(response)) = inflow else {
                    panic!("only responses: {inflow:?}");
                };
                let headers = response.headers().count();
                seen.push((headers, response.into_body()));
            }
        }
        assert_eq!(seen, [(2, b"a\nb".to_vec()), (4, Vec::new())]);
        assert!(inlet.is_empty());
    }
}
