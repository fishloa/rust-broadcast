//! Pure conversion functions (the foundation layer).
mod emsg;
pub use emsg::{
    EmsgConfig, MAX_KNOWN_EVENT_DURATION, SCTE35_SCHEME, UNKNOWN_EVENT_DURATION, emsg_to_scte35,
    scte35_event_duration, scte35_to_emsg,
};

mod emsg_set;
pub use emsg_set::{event_emsg, event_emsg_at, event_timescale, unique_id};

mod emsg_convert;
pub use emsg_convert::{SegmentTiming, emsg_to_v0, emsg_to_v1};

mod daterange;
pub use daterange::scte35_to_daterange;
