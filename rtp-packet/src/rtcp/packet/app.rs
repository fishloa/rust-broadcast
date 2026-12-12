use super::*;

/// RTCP Application-defined packet (RFC 3550 §6.7, PT 204).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct App {
    /// Application subtype (carried in the header's `RC` field, 5 bits).
    pub subtype: u8,
    /// SSRC/CSRC of the source.
    pub ssrc: Ssrc,
    /// The 4-byte ASCII application name.
    pub name: [u8; APP_NAME_LEN],
    /// Application-dependent data (must be a multiple of 4 bytes when the
    /// packet carries no padding; otherwise padding fills the last word).
    pub data: Vec<u8>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.7).
    pub padding: Option<RtcpPadding>,
}

impl App {
    /// Set the trailing padding octets (RFC 3550 §6.7).
    #[must_use]
    pub fn with_padding(mut self, padding: RtcpPadding) -> Self {
        self.padding = Some(padding);
        self
    }
}

impl<'a> Parse<'a> for App {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (hdr, body, padding) = open_packet(
            bytes,
            PT_APP,
            "expected APP (204)",
            "RTCP APP",
            "RTCP APP padding",
        )?;
        need_in(body, WORD_LEN + APP_NAME_LEN, "RTCP APP ssrc+name")?;
        let ssrc = Ssrc::new(broadcast_core::wire::Reader::at(body, 0).u32("APP ssrc")?);
        let mut name = [0u8; APP_NAME_LEN];
        name.copy_from_slice(&body[WORD_LEN..WORD_LEN + APP_NAME_LEN]);
        let data = body[WORD_LEN + APP_NAME_LEN..].to_vec();
        Ok(App {
            subtype: hdr.count,
            ssrc,
            name,
            data,
            padding,
        })
    }
}

impl Serialize for App {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + WORD_LEN
            + APP_NAME_LEN
            + self.data.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "App")?;
        if !len.is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "app_data_len",
                    self.data.len() as u64,
                    "APP data plus padding must be 32-bit aligned",
                ),
            ));
        }
        if self.subtype > RTCP_COUNT_MASK {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "app_subtype",
                    self.subtype as u64,
                    "exceeds 5-bit subtype field",
                ),
            ));
        }
        write_packet_header(buf, self.subtype, PT_APP, len, self.padding.is_some())?;
        let mut off = RTCP_HEADER_LEN;
        buf[off..off + WORD_LEN].copy_from_slice(&self.ssrc.get().to_be_bytes());
        off += WORD_LEN;
        buf[off..off + APP_NAME_LEN].copy_from_slice(&self.name);
        off += APP_NAME_LEN;
        buf[off..off + self.data.len()].copy_from_slice(&self.data);
        off += self.data.len();
        write_padding_tail(buf, off, &self.padding);
        Ok(len)
    }
}
