//! The caller's bounds on reading one RTSP 2.0 header.

/// Every profile: longest header value read, 64 KiB, a hostile-input bound. The largest legitimate
/// one is a `Transport` with several base64 MIKEY messages.
const HEADER_MAX_VALUE_BYTES: usize = 64 << 10;
/// Every profile: parameters of one list element; RFC 7826 §18.54 defines 13 for `Transport`.
const HEADER_MAX_PARAMETERS: usize = 32;

/// Embedded: one service's streams or transport offers.
const HEADER_MAX_LIST_ITEMS_EMBEDDED: usize = 32;
/// Device: the same with several formats per stream.
const HEADER_MAX_LIST_ITEMS_DEVICE: usize = 64;
/// Server: an aggregate of many streams.
const HEADER_MAX_LIST_ITEMS_SERVER: usize = 256;
/// Headend: a whole multiplex as one aggregate.
const HEADER_MAX_LIST_ITEMS_HEADEND: usize = 1024;

/// What a peer may make one header parse cost. A header over a limit is refused in both
/// [`Reading`](super::Reading) modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HeaderLimits {
    /// Longest header value read.
    pub max_value_bytes: usize,
    /// Most elements of one list: `Transport` specifications, `RTP-Info` streams, `Media-Range`
    /// ranges, feature tags, `Scales` entries. Empty elements count.
    pub max_list_items: usize,
    /// Most parameters of one element, and most SSRCs of one stream.
    pub max_parameters: usize,
}

impl HeaderLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of this module,
    /// replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_value_bytes: HEADER_MAX_VALUE_BYTES,
            max_list_items: profile.select(
                HEADER_MAX_LIST_ITEMS_EMBEDDED,
                HEADER_MAX_LIST_ITEMS_DEVICE,
                HEADER_MAX_LIST_ITEMS_SERVER,
                HEADER_MAX_LIST_ITEMS_HEADEND,
            ),
            max_parameters: HEADER_MAX_PARAMETERS,
        }
    }

    /// Replace [`Self::max_value_bytes`].
    #[must_use]
    pub const fn with_max_value_bytes(mut self, max_value_bytes: usize) -> Self {
        self.max_value_bytes = max_value_bytes;
        self
    }

    /// Replace [`Self::max_list_items`].
    #[must_use]
    pub const fn with_max_list_items(mut self, max_list_items: usize) -> Self {
        self.max_list_items = max_list_items;
        self
    }

    /// Replace [`Self::max_parameters`].
    #[must_use]
    pub const fn with_max_parameters(mut self, max_parameters: usize) -> Self {
        self.max_parameters = max_parameters;
        self
    }
}
