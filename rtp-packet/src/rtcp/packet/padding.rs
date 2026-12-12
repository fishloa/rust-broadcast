use super::*;

/// The padding count (RFC 3550 §6.4.1) of a packet whose `P` bit is set:
/// "the last octet of the padding is a count of how many padding octets
/// should be ignored, including itself." `body` is everything after the
/// 4-byte common header; the count must be nonzero and no larger than it.
pub fn padding_count(body: &[u8]) -> core::result::Result<usize, PaddingCountError> {
    let count = body.last().map_or(0, |&c| usize::from(c));
    if count == 0 || count > body.len() {
        return Err(PaddingCountError {
            count,
            body: body.len(),
        });
    }
    Ok(count)
}

/// The trailing `P` (padding) octets of an RTCP packet (RFC 3550 §6.4.1):
/// "the last octet of the padding is a count of how many padding octets should
/// be ignored, including itself". The octets are retained verbatim so a
/// padded packet re-serializes byte-identically.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RtcpPadding {
    octets: Vec<u8>,
}

impl RtcpPadding {
    /// Build a padding region of `count` octets whose other octets are zero
    /// and whose last octet is the count itself. `count` counts itself.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when `count` is zero, or larger than 255.
    pub fn new(count: usize) -> Result<Self> {
        if count == 0 {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_padding_count",
                    0,
                    "must be nonzero (the count octet counts itself)",
                ),
            ));
        }
        let count_u8 = broadcast_core::len::fit_u8(count, "rtcp_padding_count").map_err(|e| {
            Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                e.field,
                e.value,
                "exceeds 8-bit RTCP padding count",
            ))
        })?;
        let mut octets = alloc::vec![0u8; count];
        octets[count - 1] = count_u8;
        Ok(Self { octets })
    }

    /// Wrap padding octets exactly as they travel on the wire, the count octet
    /// last. The fill octets before it are kept as given.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when `octets` is empty or its last octet is not
    /// its own length.
    pub fn from_octets(octets: Vec<u8>) -> Result<Self> {
        match octets.last() {
            Some(&count) if usize::from(count) == octets.len() => Ok(Self { octets }),
            _ => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_padding_count",
                    octets.last().map_or(0, |&c| u64::from(c)),
                    "the last octet must equal the padding length",
                ),
            )),
        }
    }

    /// A padding region of `fill.len() + 1` octets: the `fill` octets as
    /// given, then the count octet.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when the count exceeds 255.
    pub fn with_fill(fill: &[u8]) -> Result<Self> {
        let count =
            broadcast_core::len::fit_u8(fill.len() + 1, "rtcp_padding_count").map_err(|e| {
                Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    e.field,
                    e.value,
                    "exceeds 8-bit RTCP padding count",
                ))
            })?;
        let mut octets = Vec::with_capacity(fill.len() + 1);
        octets.extend_from_slice(fill);
        octets.push(count);
        Ok(Self { octets })
    }

    /// The octets before the count octet: RFC 3550 §6.4.1 leaves their
    /// content unspecified, a sender normally writes zero.
    #[must_use]
    pub fn fill(&self) -> &[u8] {
        &self.octets[..self.octets.len().saturating_sub(1)]
    }

    /// Whether every fill octet is zero.
    #[must_use]
    pub fn is_zero_fill(&self) -> bool {
        self.fill().iter().all(|&octet| octet == 0)
    }

    /// The padding octets exactly as they travel on the wire, the count octet
    /// (last) included.
    #[must_use]
    pub fn octets(&self) -> &[u8] {
        &self.octets
    }

    /// The padding count: the value of the last (count) octet.
    #[must_use]
    pub fn count(&self) -> usize {
        self.octets.last().map_or(0, |&c| usize::from(c))
    }

    /// Read the trailing padding of a packet whose `P` bit is set. `body` is
    /// everything after the common header; its last `count` octets are the
    /// padding. Returns `None` when the `P` bit is clear.
    pub(super) fn from_wire(
        body: &[u8],
        padding: bool,
        what: &'static str,
    ) -> Result<Option<Self>> {
        if !padding {
            return Ok(None);
        }
        if body.is_empty() {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(1, 0, what),
            ));
        }
        let count = padding_count(body).map_err(|e| {
            Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                "rtcp_padding_count",
                e.count as u64,
                "must be nonzero and no larger than the packet body",
            ))
        })?;
        Ok(Some(Self {
            octets: body[body.len() - count..].to_vec(),
        }))
    }
}

impl core::fmt::Debug for RtcpPadding {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RtcpPadding")
            .field("count", &self.count())
            .finish()
    }
}

/// Split a packet body (everything after the common header) into the region
/// before its trailing padding and the padding octets themselves, per RFC 3550
/// §6.4.1: the padding's count octet names how many trailing octets are the
/// padding, itself included. Per-type alignment checks run on the returned
/// unpadded region, not on the padding octets.
pub(super) fn split_padding<'a>(
    body: &'a [u8],
    padding: Option<&RtcpPadding>,
) -> Result<(&'a [u8], Option<RtcpPadding>)> {
    let Some(padding) = padding else {
        return Ok((body, None));
    };
    if padding.octets.len() > body.len() {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "rtcp_padding_count",
                padding.octets.len() as u64,
                "larger than the packet body",
            ),
        ));
    }
    let unpadded = &body[..body.len() - padding.octets.len()];
    Ok((unpadded, Some(padding.clone())))
}
