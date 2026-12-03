//! `tokio_util::codec` adapters over the sans-IO cores (W1 SP1.1). The cores keep
//! their APIs; a codec only moves bytes between a `BytesMut` and a core.

use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use bytes::{Buf, BytesMut};
use rtsp_types::Message;
use tokio_util::codec::{Decoder, Encoder};

use crate::client::{ClientEvent, ClientSession};
use crate::error::{Error, MessageKind, MessageParseError, Result};
use crate::interleaved::{InterleavedFrame, MAGIC};
use crate::limits::RtspLimits;

/// Runs `fut` for at most `limit`; expiry is `Error::Timeout { what }`.
pub(crate) async fn bounded<T>(
    limit: Duration,
    what: &'static str,
    fut: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| Error::Timeout { what })?
}

/// Client-side codec: bytes in -> [`ClientEvent`]s out via
/// [`ClientSession::handle_data`]; requests (already serialized by the session)
/// are written verbatim.
#[derive(Debug)]
pub(crate) struct ClientCodec {
    pub(crate) session: ClientSession,
    queue: VecDeque<ClientEvent>,
    /// A terminal decode error, held back until every event decoded before it
    /// has been handed out (audit T16, #1144).
    deferred_error: Option<Error>,
}

impl ClientCodec {
    pub(crate) fn new(session: ClientSession) -> Self {
        Self {
            session,
            queue: VecDeque::new(),
            deferred_error: None,
        }
    }
}

impl Decoder for ClientCodec {
    type Item = ClientEvent;
    type Error = Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<ClientEvent>> {
        if let Some(ev) = self.queue.pop_front() {
            return Ok(Some(ev));
        }
        if let Some(e) = self.deferred_error.take() {
            return Err(e);
        }
        if src.is_empty() {
            return Ok(None);
        }
        // The session buffers partial messages itself; hand it everything.
        let chunk = src.split();
        let outcome = self.session.handle_data(&chunk);
        self.queue.extend(outcome.events);
        self.deferred_error = outcome.error;
        match self.queue.pop_front() {
            Some(ev) => Ok(Some(ev)),
            None => self.deferred_error.take().map_or(Ok(None), Err),
        }
    }
}

impl Encoder<Vec<u8>> for ClientCodec {
    type Error = Error;
    fn encode(&mut self, item: Vec<u8>, dst: &mut BytesMut) -> Result<()> {
        dst.extend_from_slice(&item);
        Ok(())
    }
}

/// One server-side frame: a complete request, or an interleaved `$` block (§10.12).
pub(crate) enum ServerFrame {
    Request(Vec<u8>),
    Media { channel: u8, data: bytes::Bytes },
}

/// Frames a request stream. A bounded framing check (`framing::head_end`, an
/// incremental `memchr` search resumed from the last scanned offset) finds the
/// blank line ending the header block and enforces the caller's head cap on the
/// bytes buffered before it; only then is `rtsp_types::Message::parse` called,
/// once, and its `Incomplete(Some(n))` body need is remembered so a body is not
/// re-parsed until it can possibly be complete. This is not protocol parsing:
/// every header and body decision is `rtsp_types`'.
#[derive(Debug)]
pub(crate) struct ServerCodec {
    limits: RtspLimits,
    /// Buffer length below which a re-parse cannot succeed yet (body wait).
    skip_until: usize,
    /// How much of the buffer the terminator search already covered.
    scanned: usize,
    /// `Message::parse` calls made (test instrumentation).
    #[cfg(test)]
    parse_calls: usize,
}

impl ServerCodec {
    pub(crate) fn new(limits: RtspLimits) -> Self {
        Self {
            limits,
            skip_until: 0,
            scanned: 0,
            #[cfg(test)]
            parse_calls: 0,
        }
    }
}

impl Decoder for ServerCodec {
    type Item = ServerFrame;
    type Error = Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<ServerFrame>> {
        let blank = src
            .iter()
            .take_while(|byte| matches!(**byte, b'\r' | b'\n'))
            .count();
        if blank > 0 {
            src.advance(blank);
            self.scanned = 0;
            self.skip_until = 0;
        }
        if src.is_empty() {
            return Ok(None);
        }
        if src[0] == MAGIC {
            return match InterleavedFrame::parse(src)? {
                Some((frame, used)) => {
                    src.advance(used);
                    Ok(Some(ServerFrame::Media {
                        channel: frame.channel,
                        data: frame.payload,
                    }))
                }
                None => Ok(None),
            };
        }
        if src.len() < self.skip_until {
            return Ok(None);
        }
        match crate::framing::head_end(src, self.scanned, self.limits.max_head_bytes)? {
            None => {
                self.scanned = src.len();
                return Ok(None);
            }
            Some(head) => {
                if let Some(canonical) = head.canonical {
                    let mut rewritten = BytesMut::with_capacity(src.len() + canonical.len());
                    rewritten.extend_from_slice(&canonical);
                    rewritten.extend_from_slice(&src[head.end..]);
                    *src = rewritten;
                }
            }
        }
        #[cfg(test)]
        {
            self.parse_calls += 1;
        }
        match Message::<Vec<u8>>::parse(src) {
            Ok((_, used)) => {
                self.skip_until = 0;
                self.scanned = 0;
                Ok(Some(ServerFrame::Request(src.split_to(used).to_vec())))
            }
            Err(rtsp_types::ParseError::Incomplete(Some(more))) => {
                let want = src.len().saturating_add(more.get());
                if want > self.limits.max_message_bytes {
                    return Err(Error::MessageParse {
                        what: MessageKind::Request,
                        source: MessageParseError::TooLarge {
                            at_least: want,
                            limit: self.limits.max_message_bytes,
                        },
                    });
                }
                self.skip_until = want;
                Ok(None)
            }
            Err(rtsp_types::ParseError::Incomplete(None)) => {
                if src.len() > self.limits.max_head_bytes {
                    return Err(Error::MessageParse {
                        what: MessageKind::Request,
                        source: MessageParseError::TooLarge {
                            at_least: src.len(),
                            limit: self.limits.max_head_bytes,
                        },
                    });
                }
                Ok(None)
            }
            Err(error @ (rtsp_types::ParseError::Error | rtsp_types::ParseError::Invalid(_))) => {
                Err(Error::MessageParse {
                    what: MessageKind::Request,
                    source: MessageParseError::codec(&error),
                })
            }
        }
    }
}

impl Encoder<Vec<u8>> for ServerCodec {
    type Error = Error;
    fn encode(&mut self, item: Vec<u8>, dst: &mut BytesMut) -> Result<()> {
        dst.extend_from_slice(&item);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSE: &[u8] = b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nPublic: OPTIONS, DESCRIBE\r\n\r\n";

    #[tokio::test(start_paused = true)]
    async fn a_connect_that_never_completes_is_bounded() {
        let r: Result<()> = bounded(
            Duration::from_secs(3),
            "connect",
            std::future::pending::<Result<()>>(),
        )
        .await;
        assert!(matches!(r, Err(Error::Timeout { what: "connect" })));
    }

    /// Audit T16 (#1144): the events decoded before a terminal error are handed
    /// out first; the error follows on the next `decode`.
    #[test]
    fn client_codec_delivers_events_before_a_deferred_terminal_error() {
        let mut c = crate::test_support::session();
        let _ = c.options("rtsp://h/s").unwrap();
        let mut codec = ClientCodec::new(c);
        let mut buf = BytesMut::new();
        buf.extend_from_slice(RESPONSE);
        // An unterminated header block past the cap: the framing is gone, so
        // this is the terminal error the codec must defer behind the response.
        buf.extend_from_slice(b"RTSP/1.0 200 OK\r\n");
        buf.extend_from_slice(&vec![b'A'; 70 * 1024]);
        assert!(matches!(
            codec.decode(&mut buf),
            Ok(Some(ClientEvent::Response { cseq: 1, .. }))
        ));
        assert!(
            matches!(codec.decode(&mut buf), Err(Error::MessageParse { .. })),
            "then the terminal error"
        );
    }

    #[test]
    fn client_codec_reassembles_a_response_split_at_every_byte_boundary() {
        for split in 1..RESPONSE.len() {
            let mut c = crate::test_support::session();
            let _ = c.options("rtsp://h/s").unwrap();
            let mut codec = ClientCodec::new(c);
            let mut buf = BytesMut::new();
            buf.extend_from_slice(&RESPONSE[..split]);
            assert!(
                codec.decode(&mut buf).unwrap().is_none(),
                "split {split}: premature event"
            );
            buf.extend_from_slice(&RESPONSE[split..]);
            let ev = codec.decode(&mut buf).unwrap();
            assert!(
                matches!(ev, Some(ClientEvent::Response { cseq: 1, .. })),
                "split {split}: {ev:?}"
            );
        }
    }

    #[test]
    fn client_codec_one_byte_at_a_time() {
        let mut c = crate::test_support::session();
        let _ = c.options("rtsp://h/s").unwrap();
        let mut codec = ClientCodec::new(c);
        let mut buf = BytesMut::new();
        let mut got = None;
        for b in RESPONSE {
            buf.extend_from_slice(&[*b]);
            if let Some(ev) = codec.decode(&mut buf).unwrap() {
                got = Some(ev);
            }
        }
        assert!(matches!(got, Some(ClientEvent::Response { cseq: 1, .. })));
    }

    #[test]
    fn server_codec_request_split_at_every_boundary_and_pipelined_frames() {
        let req: &[u8] = b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\n\r\n";
        for split in 1..req.len() {
            let mut codec = ServerCodec::new(crate::test_support::limits());
            let mut buf = BytesMut::from(&req[..split]);
            assert!(codec.decode(&mut buf).unwrap().is_none(), "split {split}");
            buf.extend_from_slice(&req[split..]);
            assert!(
                matches!(codec.decode(&mut buf).unwrap(), Some(ServerFrame::Request(r)) if r == req)
            );
        }
        // request, then an interleaved frame, back to back in one buffer
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::new();
        buf.extend_from_slice(req);
        buf.extend_from_slice(&[0x24, 3, 0, 2, 0xAA, 0xBB]);
        assert!(matches!(
            codec.decode(&mut buf).unwrap(),
            Some(ServerFrame::Request(_))
        ));
        assert!(matches!(
            codec.decode(&mut buf).unwrap(),
            Some(ServerFrame::Media { channel: 3, ref data }) if data.as_ref() == [0xAA, 0xBB]
        ));
        assert!(codec.decode(&mut buf).unwrap().is_none());
    }

    #[test]
    fn server_codec_waits_for_a_body_without_reparsing_every_byte() {
        let head = b"ANNOUNCE rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 20\r\n\r\n";
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(&head[..]);
        assert!(codec.decode(&mut buf).unwrap().is_none());
        assert_eq!(
            codec.skip_until,
            head.len() + 20,
            "knows how many bytes it still needs"
        );
        buf.extend_from_slice(&[b'x'; 20]);
        assert!(
            matches!(codec.decode(&mut buf).unwrap(), Some(ServerFrame::Request(r)) if r.len() == head.len() + 20)
        );
    }

    fn feed_until_refused(head: &[u8], chunk: usize, total: usize) -> (usize, bool) {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(head);
        let mut peak = 0;
        let mut fed = head.len();
        loop {
            if codec.decode(&mut buf).is_err() {
                return (peak, true);
            }
            peak = peak.max(buf.len());
            if fed >= total {
                return (peak, false);
            }
            buf.extend_from_slice(&vec![b'a'; chunk]);
            fed += chunk;
        }
    }

    #[test]
    fn server_codec_bounds_a_bare_lf_terminated_head_the_parser_calls_incomplete() {
        let heads: [&[u8]; 3] = [
            b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\n\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\nCSeq: 1\n\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\nA: b\n\n",
        ];
        for head in heads {
            let (peak, refused) =
                feed_until_refused(head, 4096, 4 * crate::test_support::limits().max_head_bytes);
            assert!(refused, "{head:?}: peak {peak}");
            assert!(
                peak <= crate::test_support::limits().max_head_bytes + 4096,
                "{head:?}: peak {peak}"
            );
        }
    }

    #[test]
    fn server_codec_bounds_a_head_that_never_terminates_and_a_huge_content_length() {
        let (peak, refused) =
            feed_until_refused(b"OPTIONS rtsp://h/s RTSP/1.0\r\n", 4096, 10 * 1024 * 1024);
        assert!(
            refused && peak <= crate::test_support::limits().max_head_bytes + 4096,
            "peak {peak}"
        );
        let head = b"ANNOUNCE x RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 99999999\r\n\r\n";
        let (peak, refused) = feed_until_refused(head, 4096, 10 * 1024 * 1024);
        assert!(
            refused && peak <= crate::test_support::limits().max_message_bytes + 4096,
            "peak {peak}"
        );
    }

    #[test]
    fn server_codec_interleaved_frame_never_fulfilled_stays_within_its_length_field() {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(&[MAGIC, 0, 0xFF, 0xFF][..]);
        for _ in 0..100 {
            assert!(codec.decode(&mut buf).unwrap().is_none());
            buf.extend_from_slice(&[0u8; 100]);
        }
        assert!(buf.len() < crate::interleaved::HEADER_LEN + usize::from(u16::MAX));
    }

    #[test]
    fn server_codec_parses_every_terminator_form_to_the_crlf_request() {
        let canonical: &[u8] = b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\n\r\n";
        let forms: [&[u8]; 6] = [
            canonical,
            b"OPTIONS rtsp://h/s RTSP/1.0\nCSeq: 1\n\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\n\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\nCSeq: 1\r\n\r\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\n\n",
            b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\n\r\n",
        ];
        for head in forms {
            let mut codec = ServerCodec::new(crate::test_support::limits());
            let mut buf = BytesMut::from(head);
            match codec.decode(&mut buf) {
                Ok(Some(ServerFrame::Request(r))) => assert_eq!(r, canonical, "{head:?}"),
                other => panic!("{head:?} not parsed: {:?}", other.map(|o| o.is_some())),
            }
            assert!(buf.is_empty(), "{head:?}");
        }
    }

    #[test]
    fn server_codec_caps_a_70_kib_unterminated_head_of_a() {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(&vec![b'A'; 70 * 1024][..]);
        assert!(matches!(
            codec.decode(&mut buf),
            Err(Error::MessageParse { .. })
        ));
    }

    #[test]
    fn server_codec_caps_9000_valid_header_lines_without_a_blank_line() {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(&b"OPTIONS rtsp://h/s RTSP/1.0\r\n"[..]);
        buf.extend_from_slice(&b"X-A: b\r\n".repeat(9000));
        assert!(matches!(
            codec.decode(&mut buf),
            Err(Error::MessageParse { .. })
        ));
    }

    fn announce_with_body(body_len: usize) -> String {
        format!("ANNOUNCE rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\nContent-Length: {body_len}\r\n\r\n")
    }

    /// #2860: a `Content-Length` past `crate::test_support::limits().max_message_bytes` is refused with the
    /// typed `TooLarge` error rather than waiting for the body forever.
    #[test]
    fn server_codec_rejects_a_body_beyond_the_message_cap() {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(announce_with_body(3_000_000).as_bytes());
        match codec.decode(&mut buf) {
            Err(Error::MessageParse {
                what: MessageKind::Request,
                source: MessageParseError::TooLarge { at_least, limit },
            }) => {
                assert!(at_least > limit);
                assert_eq!(limit, crate::test_support::limits().max_message_bytes);
            }
            Err(other) => panic!("expected TooLarge, got {other:?}"),
            Ok(_) => panic!("expected TooLarge, got a decoded frame"),
        }
    }
    /// #2860: exactly at the cap is still accepted (the codec waits for the
    /// body); one byte over is refused.
    #[test]
    fn server_codec_message_cap_boundary_inclusive() {
        let mut body_len = crate::test_support::limits().max_message_bytes;
        loop {
            let head = announce_with_body(body_len);
            let total = head.len() + body_len;
            match total.cmp(&crate::test_support::limits().max_message_bytes) {
                core::cmp::Ordering::Equal => break,
                core::cmp::Ordering::Greater => {
                    body_len -= total - crate::test_support::limits().max_message_bytes
                }
                core::cmp::Ordering::Less => {
                    body_len += crate::test_support::limits().max_message_bytes - total
                }
            }
        }
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(announce_with_body(body_len).as_bytes());
        assert!(
            codec.decode(&mut buf).unwrap().is_none(),
            "at the cap is a body wait, not an error"
        );
        assert_eq!(
            codec.skip_until,
            crate::test_support::limits().max_message_bytes
        );

        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(announce_with_body(body_len + 1).as_bytes());
        assert!(matches!(
            codec.decode(&mut buf),
            Err(Error::MessageParse {
                source: MessageParseError::TooLarge { .. },
                ..
            })
        ));
    }

    #[test]
    fn the_message_cap_is_two_mebibytes_of_total_message() {
        let head_len = announce_with_body(2_097_152).len();
        let body_len = 2_097_152 - head_len;
        let head = announce_with_body(body_len);
        assert_eq!(head.len() + body_len, 2_097_152);

        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(head.as_bytes());
        assert!(
            codec.decode(&mut buf).unwrap().is_none(),
            "a message of exactly 2 MiB still fits"
        );
        assert_eq!(codec.skip_until, 2_097_152);
        buf.extend(std::iter::repeat_n(b'x', body_len));
        assert!(matches!(
            codec.decode(&mut buf),
            Ok(Some(ServerFrame::Request(_)))
        ));

        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::from(announce_with_body(body_len + 1).as_bytes());
        match codec.decode(&mut buf) {
            Err(Error::MessageParse {
                source: MessageParseError::TooLarge { at_least, limit },
                ..
            }) => {
                assert_eq!(at_least, 2_097_153);
                assert_eq!(limit, 2_097_152);
            }
            Ok(_) => panic!("expected TooLarge, got a decoded frame"),
            Err(other) => panic!("expected TooLarge, got {other:?}"),
        }
    }

    #[test]
    fn server_codec_parses_once_per_message_even_when_fed_a_byte_at_a_time() {
        let req: &[u8] = b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\n\r\n";
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::new();
        let mut got = 0;
        for b in req {
            buf.extend_from_slice(&[*b]);
            if codec.decode(&mut buf).unwrap().is_some() {
                got += 1;
            }
        }
        assert_eq!(got, 1);
        assert_eq!(codec.parse_calls, 1, "no parse before the terminator");
    }

    #[test]
    fn server_codec_enforces_the_callers_head_and_message_caps() {
        let mut limits = crate::test_support::limits();
        limits.max_head_bytes = 128;
        limits.max_message_bytes = 512;
        let mut codec = ServerCodec::new(limits);
        let mut buf = BytesMut::from(&b"OPTIONS rtsp://h/s RTSP/1.0\r\nX-Pad: "[..]);
        buf.extend_from_slice(&[b'a'; 256]);
        assert!(
            codec.decode(&mut buf).is_err(),
            "a head past the caller's cap"
        );
        let mut codec = ServerCodec::new(limits);
        let mut buf =
            BytesMut::from(&b"ANNOUNCE x RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 4096\r\n\r\n"[..]);
        assert!(
            codec.decode(&mut buf).is_err(),
            "a body past the caller's message cap"
        );
    }

    #[test]
    fn blank_lines_before_a_request_are_dropped_not_reparsed_on_every_feed() {
        let mut codec = ServerCodec::new(crate::test_support::limits());
        let mut buf = BytesMut::new();
        for _ in 0..4096 {
            buf.extend_from_slice(b"\n\r");
            assert!(
                codec
                    .decode(&mut buf)
                    .expect("blank lines are not an error")
                    .is_none()
            );
        }
        assert!(
            buf.len() <= 1,
            "leading CR and LF bytes carry nothing to keep"
        );
        assert_eq!(
            codec.parse_calls, 0,
            "no message parse for blank lines alone"
        );
        buf.extend_from_slice(b"\nOPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n");
        assert!(matches!(
            codec.decode(&mut buf).expect("decodes"),
            Some(ServerFrame::Request(request)) if request.ends_with(b"CSeq: 1\r\n\r\n")
        ));
    }
}
