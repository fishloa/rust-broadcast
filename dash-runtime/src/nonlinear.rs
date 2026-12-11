//! Non-linear playback (ISO/IEC 23009-1:2026 Annex L): the selection
//! windows a `urn:mpeg:dash:nonlinearplayback:2020` event stream offers and
//! the callback that reports the application's choice.
//!
//! **Spec:** L.3.3 (selection callback), L.3.4.1-L.3.4.3, Tables L.1 and
//! L.2. Verbatim text:
//! `private/specs-verified/dash/23009-1-2026/annex-l-nonlinear-playback.md`.
//!
//! The decision is the application's (L.2); the client reports what it
//! chose with [`callback_url`] and picks up the extended MPD at its next
//! refresh (L.3.5).
//!
//! Readings the code takes:
//!
//! * The callback URL is `@contactURL` with the path segments `<Period@id>`
//!   (one segment, escaped) and `selection` appended,
//!   with the query `parameter=<Selection@parameter>`: the only form L.3.3
//!   gives, in all three of its examples; the text names the query key
//!   `parameter` and its value the chosen `@parameter`.
//! * `@dataEncoding="base64"` makes the client decode `@data` before handing
//!   it on (Table L.2). Table L.1 describes `@selectionInfo` as an encoding
//!   flag, but its schema type is a plain string and example G.24 carries a
//!   prompt in it, so it is handed on as text.
//! * `Selection` has no body in the schema (`SelectionType` is attributes
//!   only), so the "body takes precedence" sentence of Table L.2 has nothing
//!   to act on.

use std::time::Duration;

use broadcast_common::base64::base64_decode_strict;
use broadcast_dash::{ContentEncoding, EventPayload, EventStream, StreamEvent};
use url::Url;

/// L.3.4.1: the non-linear playback event scheme.
pub const SCHEME_NONLINEAR: &str = "urn:mpeg:dash:nonlinearplayback:2020";
/// L.3.3: the path segment after the Period id.
const SELECTION_PATH: &str = "selection";
/// L.3.3: the query key of the choice.
const SELECTION_KEY: &str = "parameter";

/// One available Period of a node (Table L.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Choice {
    /// `@parameter`: what the callback reports.
    pub parameter: String,
    /// `@data`, base64-decoded when `@dataEncoding` says so.
    pub data: Option<Vec<u8>>,
}

/// A selection window of the Period being played (L.3.4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NonLinearSelection {
    /// `Event@id`.
    pub id: Option<u64>,
    /// Start of the window from the Period start.
    pub start: Duration,
    /// Length of the window, when given.
    pub duration: Option<Duration>,
    /// `@selectionInfo`: what the choices share.
    pub selection_info: Option<String>,
    /// `@contactURL`.
    pub contact_url: String,
    /// The choices.
    pub choices: Vec<Choice>,
    /// `EventStream@value`: where the format of `@data` is described.
    pub data_format: Option<String>,
}

/// Why a selection event cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NonLinearError {
    /// The event carries no `SelectionInfo`.
    #[error("non-linear playback event without SelectionInfo")]
    MissingSelectionInfo,
    /// A base64 `@data` does not decode.
    #[error("Selection@data is not valid base64")]
    InvalidData,
    /// `@contactURL` with the Period id does not form a URL.
    #[error("SelectionInfo@contactURL does not form a URL")]
    InvalidContactUrl,
    /// A `Period@id` of `.` or `..` cannot be one URL path segment: URL
    /// parsing (RFC 3986 section 5.2.4, WHATWG) removes it, escaped or not.
    #[error("Period@id is a dot segment and cannot be a callback path segment")]
    UnrepresentablePeriodId,
}

impl NonLinearError {
    /// Stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::MissingSelectionInfo => "missing_selection_info",
            Self::InvalidData => "invalid_data",
            Self::InvalidContactUrl => "invalid_contact_url",
            Self::UnrepresentablePeriodId => "unrepresentable_period_id",
        }
    }
}

const NANOS_PER_SECOND: u128 = 1_000_000_000;

fn ticks(value: u64, timescale: u32) -> Duration {
    let nanos = u128::from(value) * NANOS_PER_SECOND / u128::from(timescale.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

impl NonLinearSelection {
    /// The selection window of `event`, or `None` for another scheme.
    ///
    /// # Errors
    /// [`NonLinearError`] for an event of the scheme without a usable
    /// `SelectionInfo`.
    pub fn from_mpd(
        stream: &EventStream,
        event: &StreamEvent,
    ) -> Option<Result<Self, NonLinearError>> {
        (stream.scheme_id_uri == SCHEME_NONLINEAR).then(|| Self::build(stream, event))
    }

    fn build(stream: &EventStream, event: &StreamEvent) -> Result<Self, NonLinearError> {
        let Some(EventPayload::SelectionInfo(info)) = &event.payload else {
            return Err(NonLinearError::MissingSelectionInfo);
        };
        let ts = stream.timescale.map_or(1, |t| t.get());
        let pto = stream.presentation_time_offset.unwrap_or(0);
        let choices = info
            .selections
            .iter()
            .map(|s| {
                let data = match (&s.data, s.data_encoding) {
                    (Some(d), Some(ContentEncoding::Base64)) => {
                        Some(base64_decode_strict(d).map_err(|_| NonLinearError::InvalidData)?)
                    }
                    (Some(d), _) => Some(d.clone().into_bytes()),
                    (None, _) => None,
                };
                Ok(Choice {
                    parameter: s.parameter.clone(),
                    data,
                })
            })
            .collect::<Result<_, NonLinearError>>()?;
        Ok(Self {
            id: event.id,
            start: ticks(event.presentation_time.saturating_sub(pto), ts),
            duration: event.duration.map(|d| ticks(d, ts)),
            selection_info: info.selection_info.clone(),
            contact_url: info.contact_url.clone(),
            choices,
            data_format: stream.value.clone(),
        })
    }

    /// The callback reporting `choice` from the Period `period_id` (L.3.3),
    /// resolved against `base` when `@contactURL` is relative.
    ///
    /// # Errors
    /// [`NonLinearError::InvalidContactUrl`].
    pub fn callback_url(
        &self,
        base: &Url,
        period_id: &str,
        choice: &Choice,
    ) -> Result<Url, NonLinearError> {
        callback_url(base, &self.contact_url, period_id, &choice.parameter)
    }
}

/// The L.3.3 callback: `<contactURL><period_id>/selection?parameter=<value>`.
///
/// # Errors
/// [`NonLinearError::InvalidContactUrl`].
pub fn callback_url(
    base: &Url,
    contact_url: &str,
    period_id: &str,
    parameter: &str,
) -> Result<Url, NonLinearError> {
    let mut url = base
        .join(contact_url)
        .map_err(|_| NonLinearError::InvalidContactUrl)?;
    if matches!(period_id, "." | "..") {
        return Err(NonLinearError::UnrepresentablePeriodId);
    }
    url.path_segments_mut()
        .map_err(|()| NonLinearError::InvalidContactUrl)?
        .pop_if_empty()
        .push(period_id)
        .push(SELECTION_PATH);
    url.query_pairs_mut()
        .clear()
        .append_pair(SELECTION_KEY, parameter);
    Ok(url)
}
