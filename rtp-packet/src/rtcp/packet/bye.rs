use super::*;

/// RTCP Goodbye (RFC 3550 §6.6, PT 203).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Bye {
    /// The SSRC/CSRC sources leaving (`SC` of them).
    pub sources: Vec<u32>,
    /// Optional textual reason for leaving.
    pub reason: Option<String>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.6). The null octets that fill the word after a reason are
    /// separate from it and are not listed here.
    pub padding: Option<RtcpPadding>,
}

impl Bye {
    /// Unpadded byte length of the reason field (length octet + text), if any.
    fn reason_unpadded_len(&self) -> usize {
        match &self.reason {
            Some(r) => 1 + r.len(),
            None => 0,
        }
    }

    fn padding_len(&self) -> usize {
        self.padding.as_ref().map_or(0, |p| p.octets().len())
    }
}

impl<'a> Parse<'a> for Bye {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (hdr, body, padding) = open_packet(
            bytes,
            PT_BYE,
            "expected BYE (203)",
            "RTCP BYE",
            "RTCP BYE padding",
        )?;
        let total = hdr.total_len();
        let sc = hdr.count as usize;
        need_in(body, sc * WORD_LEN, "RTCP BYE sources")?;
        let mut sources = Vec::with_capacity(sc);
        let mut off = 0;
        for _ in 0..sc {
            sources.push(broadcast_core::wire::Reader::at(body, off).u32("BYE source")?);
            off += WORD_LEN;
        }
        // Optional reason: a length octet + text, if any bytes remain.
        let reason = if off < body.len() {
            let len = body[off] as usize;
            off += 1;
            let end = off + len;
            need_in(body, end, "RTCP BYE reason text")?;
            let text = core::str::from_utf8(&body[off..end])
                .map(String::from)
                .map_err(|_| {
                    Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                        "bye_reason",
                        0,
                        "not valid UTF-8",
                    ))
                })?;
            Some(text)
        } else {
            None
        };
        let bye = Bye {
            sources,
            reason,
            padding,
        };
        let mut again = alloc::vec![0u8; bye.serialized_len()];
        if bye.serialize_into(&mut again).is_err() || again[..] != bytes[..total] {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "bye_trailing_bytes",
                    (body.len() - off) as u64,
                    "bytes after the reason text that a BYE does not carry",
                ),
            ));
        }
        Ok(bye)
    }
}

impl Serialize for Bye {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let raw = RTCP_HEADER_LEN
            + self.sources.len() * WORD_LEN
            + self.reason_unpadded_len()
            + self.padding_len();
        raw.next_multiple_of(WORD_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Bye")?;
        if self.sources.len() > MAX_COUNT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_source_count",
                    self.sources.len() as u64,
                    "exceeds 5-bit SC field",
                ),
            ));
        }
        if let Some(r) = &self.reason
            && r.len() > u8::MAX as usize
        {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "bye_reason_len",
                    r.len() as u64,
                    "exceeds 8-bit reason length",
                ),
            ));
        }
        for b in buf[..len].iter_mut() {
            *b = 0;
        }
        write_packet_header(
            &mut *buf,
            self.sources.len() as u8,
            PT_BYE,
            len,
            self.padding.is_some(),
        )?;
        let mut off = RTCP_HEADER_LEN;
        for src in &self.sources {
            buf[off..off + WORD_LEN].copy_from_slice(&src.to_be_bytes());
            off += WORD_LEN;
        }
        if let Some(r) = &self.reason {
            buf[off] = r.len() as u8;
            off += 1;
            buf[off..off + r.len()].copy_from_slice(r.as_bytes());
        }
        write_padding_tail(buf, len - self.padding_len(), &self.padding);
        Ok(len)
    }
}
