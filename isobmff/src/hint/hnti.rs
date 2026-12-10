use super::*;

// hnti — Hint Information Box (§9.1.4)
// ---------------------------------------------------------------------------

/// The movie-level RTP hint information box (`rtp `, §9.1.4.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpHintInformation {
    description_format: [u8; BOX_TYPE_SIZE],
    sdp_text: Vec<u8>,
}

impl RtpHintInformation {
    /// Build one from its description format and SDP text.
    #[must_use]
    pub fn new(description_format: [u8; BOX_TYPE_SIZE], sdp_text: &[u8]) -> Self {
        Self {
            description_format,
            sdp_text: sdp_text.to_vec(),
        }
    }

    /// `descriptionformat`, which §9.1.4.2 fixes to `sdp `.
    #[must_use]
    pub const fn description_format(&self) -> [u8; BOX_TYPE_SIZE] {
        self.description_format
    }

    /// The `sdptext` bytes, each line `<crlf>`-terminated.
    #[must_use]
    pub fn sdp_text(&self) -> &[u8] {
        &self.sdp_text
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, BOX_TYPE_SIZE, "rtp sdp descriptionformat")?;
        let mut description_format = [0u8; BOX_TYPE_SIZE];
        description_format.copy_from_slice(&body[..BOX_TYPE_SIZE]);
        Ok(Self {
            description_format,
            sdp_text: body[BOX_TYPE_SIZE..].to_vec(),
        })
    }
}

impl<'a> Parse<'a> for RtpHintInformation {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &RTP, "expected rtp")?.payload())
    }
}

impl Serialize for RtpHintInformation {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + BOX_TYPE_SIZE + self.sdp_text.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RtpHintInformation")?;
        let mut cursor = write_box_header(buf, &RTP, need)?;
        buf[cursor..cursor + BOX_TYPE_SIZE].copy_from_slice(&self.description_format);
        cursor += BOX_TYPE_SIZE;
        buf[cursor..cursor + self.sdp_text.len()].copy_from_slice(&self.sdp_text);
        Ok(cursor + self.sdp_text.len())
    }
}

/// The track-level SDP hint information box (`sdp `, §9.1.4.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SdpHintInformation {
    sdp_text: Vec<u8>,
}

impl SdpHintInformation {
    /// Build one from its SDP text.
    #[must_use]
    pub fn new(sdp_text: &[u8]) -> Self {
        Self {
            sdp_text: sdp_text.to_vec(),
        }
    }

    /// The `sdptext` bytes.
    #[must_use]
    pub fn sdp_text(&self) -> &[u8] {
        &self.sdp_text
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        Ok(Self {
            sdp_text: body.to_vec(),
        })
    }
}

impl<'a> Parse<'a> for SdpHintInformation {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &SDP, "expected sdp")?.payload())
    }
}

impl Serialize for SdpHintInformation {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.sdp_text.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SdpHintInformation")?;
        let cursor = write_box_header(buf, &SDP, need)?;
        buf[cursor..cursor + self.sdp_text.len()].copy_from_slice(&self.sdp_text);
        Ok(cursor + self.sdp_text.len())
    }
}

/// One child of the hint information box, in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HintInformationChild {
    /// The movie-level `rtp ` box (§9.1.4.2).
    Rtp(RtpHintInformation),
    /// The track-level `sdp ` box (§9.1.4.3).
    Sdp(SdpHintInformation),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for HintInformationChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Rtp(inner) => inner.serialized_len(),
            Self::Sdp(inner) => inner.serialized_len(),
            Self::Opaque(opaque) => opaque.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Rtp(inner) => inner.serialize_into(buf),
            Self::Sdp(inner) => inner.serialize_into(buf),
            Self::Opaque(opaque) => opaque.serialize_into(buf),
        }
    }
}

/// The Hint Information Box (`hnti`, §9.1.4) — movie and track level.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HintInformationBox {
    children: Vec<HintInformationChild>,
}

impl HintInformationBox {
    /// An empty container.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[HintInformationChild] {
        &self.children
    }

    /// The movie-level RTP information, when present.
    #[must_use]
    pub fn rtp(&self) -> Option<&RtpHintInformation> {
        self.children.iter().find_map(|child| match child {
            HintInformationChild::Rtp(rtp) => Some(rtp),
            _ => None,
        })
    }

    /// The track-level SDP information, when present.
    #[must_use]
    pub fn sdp(&self) -> Option<&SdpHintInformation> {
        self.children.iter().find_map(|child| match child {
            HintInformationChild::Sdp(sdp) => Some(sdp),
            _ => None,
        })
    }

    /// Append a child.
    pub fn push(&mut self, child: HintInformationChild) {
        self.children.push(child);
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut children = Vec::new();
        for child in crate::box_types::BoxIter::new(body) {
            let child = child?;
            children.push(if child.four_cc() == RTP {
                HintInformationChild::Rtp(RtpHintInformation::parse_body(child.payload())?)
            } else if child.four_cc() == SDP {
                HintInformationChild::Sdp(SdpHintInformation::parse_body(child.payload())?)
            } else {
                HintInformationChild::Opaque(opaque_from_child(&child))
            });
        }
        Ok(Self { children })
    }
}

impl<'a> Parse<'a> for HintInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &HNTI, "expected hnti")?.payload())
    }
}

impl Serialize for HintInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HintInformationBox")?;
        let mut cursor = write_box_header(buf, &HNTI, need)?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
