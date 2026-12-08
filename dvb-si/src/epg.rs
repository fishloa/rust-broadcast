//! EPG convenience layer.
//!
//! This module provides a high-level store for EIT (Event Information Table) data,
//! making it easy to query the "now and next" events for a service and export
//! a full EPG schedule.
//!
//! It wraps [`crate::collect::EitCollector`] to handle the multi-section
//! reassembly of EIT tables and maintains a deduplicated, time-ordered event list
//! for each service keyed by `(original_network_id, transport_stream_id, service_id)`.
//!
//! # Memory bounds
//!
//! The store is bounded to prevent memory-exhaustion from hostile
//! or pathological EIT input — an attacker who controls
//! `original_network_id`/`transport_stream_id`/`service_id`/`event_id` could
//! otherwise grow the cache without bound. The caller supplies every cap in
//! an [`EpgLimits`]; the library chooses none. Two caps apply to the cache:
//!
//! * **`max_services`** — caps the number of
//!   distinct [`ServiceKey`] entries. When the cap is reached, a *new* key
//!   evicts the least-recently-touched existing service instead of being
//!   skipped forever (r02-W5) — [`EpgStore::retain_services`] or
//!   [`EpgStore::clear`] are still the explicit, application-defined way to
//!   prune.
//! * **`max_events_per_service`** — caps the number of events stored per service. When a service's cap is
//!   reached, a *new* `event_id` evicts that service's earliest-starting
//!   event (the one most likely already in the past) instead of being
//!   skipped forever; existing event_ids are still updated in place on
//!   version churn.
//!
//! Both caps now evict rather than wall off new keys forever, so a
//! long-running receiver keeps updating without needing to call
//! `retain_services`/`clear` on a timer just to avoid going stale (r02-W5).
//! [`EpgStore::services_evicted_for_capacity`] and
//! [`EpgStore::events_evicted_for_capacity`] expose the eviction counts, the
//! same shape as [`crate::collect::EitCollector`]'s.
//!
//! # Quickstart
//!
//! ```rust
//! use dvb_si::epg::{EpgLimits, EpgStore};
//! use dvb_si::services::ServiceKey;
//! use dvb_si::collect::SectionSetCollector;
//! use jiff::{civil::date, tz::TimeZone};
//!
//! let mut store = EpgStore::new(EpgLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_services(64)
//!     .with_max_events_per_service(512)
//!     .with_collector_max_logical_keys(64 * 17));
//!
//! // Feed EIT sections (from a TS demux, file, etc.)
//! // store.feed(&eit_section_bytes)?;
//!
//! let key = ServiceKey {
//!     original_network_id: 1,
//!     transport_stream_id: 1,
//!     service_id: 100,
//! };
//!
//! // Query now/next (requires EIT present/following data to be fed first)
//! let now = TimeZone::UTC.to_timestamp(date(2026, 6, 10).at(20, 0, 0, 0)).unwrap();
//! let (now_evt, next_evt) = store.now_and_next(key, now);
//! if let Some(evt) = now_evt {
//!     println!("Now:  {} (until {})",
//!         evt.event_name.as_deref().unwrap_or("?"),
//!         evt.start_time.and_then(|t| t.checked_add(evt.duration.unwrap_or_default()).ok())
//!             .map(|e| e.to_string()).unwrap_or_default());
//! }
//! if let Some(evt) = next_evt {
//!     println!("Next: {} at {}",
//!         evt.event_name.as_deref().unwrap_or("?"),
//!         evt.start_time.map(|t| t.to_string()).unwrap_or_default());
//! }
//! // Print tonight's schedule (events from 20:00 to midnight)
//! let tonight = TimeZone::UTC.to_timestamp(date(2026, 6, 10).at(20, 0, 0, 0)).unwrap();
//! let midnight = TimeZone::UTC.to_timestamp(date(2026, 6, 11).at(0, 0, 0, 0)).unwrap();
//! if let Some(events) = store.schedule(key, tonight, midnight) {
//!     for evt in &events {
//!         println!("{:>5}  {}",
//!             evt.start_time.map(|t| t.strftime("%H:%M").to_string()).unwrap_or_default(),
//!             evt.event_name.as_deref().unwrap_or("?"));
//!     }
//! }
//! ```
//!
//! # Pruning policy
//!
//! The store accumulates events within its configured caps. To bound growth
//! under schedule churn, use [`EpgStore::retain_services`] to remove services
//! that are no longer of interest and [`EpgStore::clear`] to reset all state at
//! a carousel boundary.  The underlying [`crate::collect::EitCollector`] handles
//! version-driven section-set replacement automatically — when the
//! `version_number` on a sub-table changes, the old partial set is discarded and
//! a new one begins.  Callers scanning a full carousel cycle can `clear()` and
//! start fresh, or `retain_services` to keep only the active service list.

use crate::collect::CollectResult;
use crate::tables::RunningStatus;
use alloc::collections::{BTreeMap, VecDeque};
#[cfg(feature = "serde")]
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use mpeg_ts::pid::Pid;

use crate::services::ServiceKey;

/// A parental rating entry from a
/// [`ParentalRatingDescriptor`](crate::descriptors::parental_rating::ParentalRatingDescriptor).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Rating {
    /// Three-character ISO 3166 country code.
    pub country: String,
    /// Rating code per EN 300 468 §6.2.13 (0x01..=0x0F => minimum age = value+3).
    pub value: u8,
}

impl Rating {
    /// Minimum age if `value` falls in the range 0x01..=0x0F, else `None`.
    #[must_use]
    pub fn minimum_age(&self) -> Option<u8> {
        match self.value {
            0x01..=0x0F => Some(self.value + 3),
            _ => None,
        }
    }
}

/// CRID type per TS 102 323 Table 117.
///
/// Re-exported from [`crate::descriptors::content_identifier::CridType`].
pub use crate::descriptors::content_identifier::CridType;

/// A content reference identifier entry from a
/// [`ContentIdentifierDescriptor`](crate::descriptors::content_identifier::ContentIdentifierDescriptor).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Crid {
    /// CRID type (TS 102 323 Table 117: 0x01 = item of content, 0x02 = series, 0x03 = recommendation).
    pub crid_type: CridType,
    /// The CRID locator string.
    pub crid: String,
}

/// An item (description-value pair) from an extended event descriptor fragment.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ExtendedItem {
    /// Item description.
    pub description: String,
    /// Item value.
    pub item: String,
}

/// One language's grouped extended-event text/items (EN 300 468 §6.2.15).
///
/// [`ExtendedEventDescriptor`](crate::descriptors::extended_event::ExtendedEventDescriptor)
/// fragments are grouped by `ISO_639_language_code` before concatenating by
/// `descriptor_number` — a bilingual event's fragments of each language are
/// interleaved in wire order, so sorting by `descriptor_number` alone (with
/// no grouping) would mix the languages into one string.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ExtendedEventLanguage {
    /// ISO 639 language code from the descriptor.
    pub language_code: crate::text::LangCode,
    /// Concatenated text for this language, sorted by `descriptor_number`.
    pub text: String,
    /// Accumulated items for this language, sorted by `descriptor_number`.
    pub items: Vec<ExtendedItem>,
}

/// A content genre nibble triplet from a
/// [`ContentDescriptor`](crate::descriptors::content::ContentDescriptor).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ContentNibble {
    /// Content nibble level 1 (category).
    pub level_1: u8,
    /// Content nibble level 2 (sub-category).
    pub level_2: u8,
    /// User-defined byte.
    pub user: u8,
}

impl ContentNibble {
    /// Level-1 broad category per EN 300 468 Table 29.
    #[must_use]
    pub fn genre(&self) -> crate::descriptors::content::ContentGenre {
        crate::descriptors::content::ContentGenre::from_nibble_1(self.level_1)
    }

    /// Most specific genre name per EN 300 468 Table 29.
    #[must_use]
    pub fn genre_name(&self) -> &'static str {
        crate::descriptors::content::content_genre_name(self.level_1, self.level_2)
    }
}

/// A decoded view of an EPG event.
///
/// Extracted from [`crate::collect::CompleteEitEvent`] with commonly needed
/// descriptor fields pre-decoded and extended text concatenated per
/// EN 300 468 §6.2.15.
///
/// # Limitations
///
/// Only the first descriptor of each kind (short_event, content,
/// parental_rating, content_identifier) is decoded per event; EIT events
/// may carry multiple language variants and only the first is taken.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EpgEvent {
    /// 16-bit event_id.
    pub event_id: u16,
    /// Decoded start time (MJD + BCD UTC), if valid.
    pub start_time: Option<jiff::Timestamp>,
    /// Decoded BCD duration, if valid.
    pub duration: Option<core::time::Duration>,
    /// 3-bit running status (EN 300 468 Table 6).
    pub running_status: RunningStatus,
    /// free_CA_mode.
    pub free_ca_mode: bool,
    /// Decoded short event name (from
    /// [`ShortEventDescriptor`](crate::descriptors::short_event::ShortEventDescriptor)),
    /// if present and decodeable.
    pub event_name: Option<String>,
    /// Decoded short event text, if present and decodeable.
    pub event_text: Option<String>,
    /// Concatenated extended event text for the first language encountered
    /// (in wire order) among all
    /// [`ExtendedEventDescriptor`](crate::descriptors::extended_event::ExtendedEventDescriptor)
    /// fragments, per EN 300 468 §6.2.15: that language's own fragments are
    /// sorted by `descriptor_number` and concatenated directly (no
    /// separator). A different language's fragments are never mixed in —
    /// see [`extended_by_language`](Self::extended_by_language) for the
    /// rest.
    pub extended_text: Option<String>,
    /// Accumulated extended event items (description, value) for the same
    /// first language as [`extended_text`](Self::extended_text), sorted by
    /// `descriptor_number`.
    #[cfg_attr(feature = "serde", serde(default))]
    pub extended_items: Vec<ExtendedItem>,
    /// Extended event text/items grouped by language, one entry per
    /// distinct `ISO_639_language_code` seen, in first-seen wire order.
    /// [`extended_text`](Self::extended_text)/[`extended_items`](Self::extended_items)
    /// are this list's first entry.
    #[cfg_attr(feature = "serde", serde(default))]
    pub extended_by_language: Vec<ExtendedEventLanguage>,
    /// Content genre entries from
    /// [`ContentDescriptor`](crate::descriptors::content::ContentDescriptor).
    #[cfg_attr(feature = "serde", serde(default))]
    pub content_nibbles: Vec<ContentNibble>,
    /// Parental rating entries from
    /// [`ParentalRatingDescriptor`](crate::descriptors::parental_rating::ParentalRatingDescriptor).
    #[cfg_attr(feature = "serde", serde(default))]
    pub ratings: Vec<Rating>,
    /// CRID entries from
    /// [`ContentIdentifierDescriptor`](crate::descriptors::content_identifier::ContentIdentifierDescriptor).
    #[cfg_attr(feature = "serde", serde(default))]
    pub crids: Vec<Crid>,
}

impl EpgEvent {
    /// Decode a wire [`EitEvent`](crate::tables::eit::EitEvent) directly,
    /// sharing the descriptor decoding of [`event_to_epg`].
    pub(crate) fn from_eit_event(event: &crate::tables::eit::EitEvent<'_>) -> Self {
        let descriptors: Vec<crate::Result<crate::descriptors::AnyDescriptor<'_>>> =
            event.descriptors.iter().collect();
        Self::from_decoded(
            event.event_id,
            event.start_time_utc(),
            event.duration(),
            event.running_status,
            event.free_ca_mode,
            &descriptors,
        )
    }

    fn from_decoded(
        event_id: u16,
        start_time: Option<jiff::Timestamp>,
        duration: Option<core::time::Duration>,
        running_status: RunningStatus,
        free_ca_mode: bool,
        descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
    ) -> Self {
        let (event_name, event_text) = extract_short_event(descriptors);
        let extended_by_language = extract_extended(descriptors);
        let (extended_text, extended_items) = match extended_by_language.first() {
            Some(first) => (Some(first.text.clone()), first.items.clone()),
            None => (None, Vec::new()),
        };
        let content_nibbles = extract_content(descriptors);
        let ratings = extract_ratings(descriptors);
        let crids = extract_crids(descriptors);

        EpgEvent {
            event_id,
            start_time,
            duration,
            running_status,
            free_ca_mode,
            event_name,
            event_text,
            extended_text,
            extended_items,
            extended_by_language,
            content_nibbles,
            ratings,
            crids,
        }
    }
}

/// Serialisable service data exposed by [`EpgStore`] serde export.
#[cfg(feature = "serde")]
#[derive(Debug, Clone, serde::Serialize)]
struct ServiceData {
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    service_name: Option<String>,
    events: Vec<EpgEvent>,
}

/// Sections-map keys one EIT service can occupy in the underlying
/// [`crate::collect::EitCollector`]: one present/following key, plus up to 16
/// schedule table_ids for one schedule kind (`table_id` `0x50..=0x5F` or
/// `0x60..=0x6F`, ETSI EN 300 468 §5.1.3 Table 2 — 16 values each). This is
/// the floor named by issue #1002's remediation; a stream carrying both
/// actual and other schedule ranges can use up to double it.
///
/// A caller sizing [`EpgLimits::collector_max_logical_keys`] multiplies its
/// `max_services` by [`crate::collect::EIT_LOGICAL_KEYS_PER_SERVICE`] so the
/// two caps do not contradict each other.
pub use crate::collect::EIT_LOGICAL_KEYS_PER_SERVICE;

/// The caps an [`EpgStore`] works within, all chosen by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EpgLimits {
    /// Distinct [`ServiceKey`] entries cached. At the cap a new service evicts
    /// the least-recently-touched one.
    pub max_services: usize,
    /// Events cached per service. At the cap a new `event_id` evicts that
    /// service's earliest-starting event.
    pub max_events_per_service: usize,
    /// Logical keys of the underlying [`crate::collect::EitCollector`], see
    /// [`EIT_LOGICAL_KEYS_PER_SERVICE`].
    pub collector_max_logical_keys: usize,
}

impl EpgLimits {
    /// The [`broadcast_core::Profile`] preset; replace any field with its
    /// `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_services: profile.select(
                EPG_SERVICES_EMBEDDED,
                EPG_SERVICES_DEVICE,
                EPG_SERVICES_SERVER,
                EPG_SERVICES_HEADEND,
            ),
            max_events_per_service: profile.select(
                EPG_EVENTS_EMBEDDED,
                EPG_EVENTS_DEVICE,
                EPG_EVENTS_SERVER,
                EPG_EVENTS_HEADEND,
            ),
            collector_max_logical_keys: profile.select(
                crate::collect::EIT_KEYS_EMBEDDED,
                crate::collect::EIT_KEYS_DEVICE,
                crate::collect::EIT_KEYS_SERVER,
                crate::collect::EIT_KEYS_HEADEND,
            ),
        }
    }

    /// Replace the service cap.
    #[must_use]
    pub const fn with_max_services(mut self, value: usize) -> Self {
        self.max_services = value;
        self
    }

    /// Replace the per-service event cap.
    #[must_use]
    pub const fn with_max_events_per_service(mut self, value: usize) -> Self {
        self.max_events_per_service = value;
        self
    }

    /// Replace the EIT collector key cap.
    #[must_use]
    pub const fn with_collector_max_logical_keys(mut self, value: usize) -> Self {
        self.collector_max_logical_keys = value;
        self
    }
}

/// Embedded: 16 services on one program. Measured (#4834): exercised on a real fixture by the Embedded harness.
const EPG_SERVICES_EMBEDDED: usize = 16;
/// Device: 128 services a single tuner can present.
const EPG_SERVICES_DEVICE: usize = 128;
/// Server: 512 services across the programs a live origin carries.
const EPG_SERVICES_SERVER: usize = 512;
/// Headend: 1024 services of a full multiplex, the production value.
const EPG_SERVICES_HEADEND: usize = 1024;
/// Embedded: 128 events per service, an afternoon of now/next. Measured (#4834): exercised on a real fixture by the Embedded harness.
const EPG_EVENTS_EMBEDDED: usize = 128;
/// Device: 1024 events per service, about a day of schedule.
const EPG_EVENTS_DEVICE: usize = 1024;
/// Server: 4096 events per service, several days of schedule.
const EPG_EVENTS_SERVER: usize = 4096;
/// Headend: 8192 events per service, the production value.
const EPG_EVENTS_HEADEND: usize = 8192;
/// A store for EIT data, providing high-level access to program events.
///
/// Wraps a [`crate::collect::EitCollector`] and maintains a deduplicated,
/// event list per service. Optionally accepts SDT data to attach service names.
///
/// Serde export serializes the cache as a map of `ServiceKey` → service data.
///
/// # Memory bounds
///
/// The store is bounded by the [`EpgLimits`] passed to [`new`](Self::new) (see
/// the [module docs](self) for rationale).
///
/// # Limitations
///
/// Events are deduplicated by `event_id` and stored within the configured
/// per-service cap. Events removed from a re-versioned schedule, or events
/// already in the past, remain in the store until evicted by
/// [`retain_services()`](Self::retain_services) or [`clear()`](Self::clear).
///
/// # Example
///
/// ```no_run
/// use dvb_si::epg::{EpgLimits, EpgStore};
/// use dvb_si::services::ServiceKey;
///
/// let mut store = EpgStore::new(EpgLimits::for_profile(broadcast_core::Profile::Server)
///     .with_max_services(64)
///     .with_max_events_per_service(512)
///     .with_collector_max_logical_keys(64 * 17));
/// // store.feed(&eit_section_bytes).unwrap();
///
/// let key = ServiceKey {
///     original_network_id: 1,
///     transport_stream_id: 1,
///     service_id: 100,
/// };
///
/// let (now_evt, _next) = store.now_and_next(key, jiff::Timestamp::now());
/// if let Some(e) = now_evt {
///     println!("Now playing: {:?}", e.event_name);
/// }
/// ```
#[derive(Debug)]
pub struct EpgStore {
    collector: crate::collect::EitCollector,
    cache: BTreeMap<ServiceKey, ServiceEpg>,
    /// `services_tick` at the last touch (feed/feed_sdt) of each still-cached
    /// service, used to find the least-recently-touched entry to evict when
    /// `max_services` is full and a new key arrives.
    services_touch_order: BTreeMap<u64, ServiceKey>,
    services_tick: u64,
    services_evicted_for_capacity: u64,
    events_evicted_for_capacity: u64,
    max_services: usize,
    max_events_per_service: usize,
}

#[derive(Debug, Default)]
struct ServiceEpg {
    service_name: Option<String>,
    /// Deduplicated by event_id. Latest version wins (later inserts overwrite).
    events: BTreeMap<u16, EpgEvent>,
    /// The store's `services_tick` at the last touch of this service; `0` is
    /// a sentinel meaning "never touched yet".
    last_touch: u64,
}

impl EpgStore {
    /// Create a new, empty EPG store working within `limits`.
    #[must_use]
    pub fn new(limits: EpgLimits) -> Self {
        Self {
            collector: crate::collect::EitCollector::new(limits.collector_max_logical_keys),
            cache: BTreeMap::new(),
            services_touch_order: BTreeMap::new(),
            services_tick: 0,
            services_evicted_for_capacity: 0,
            events_evicted_for_capacity: 0,
            max_services: limits.max_services,
            max_events_per_service: limits.max_events_per_service,
        }
    }

    /// Build a store with the [`broadcast_core::Profile`] EPG preset.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self::new(EpgLimits::for_profile(profile))
    }

    /// Number of underlying collector section-set keys evicted so far to
    /// admit a new key at capacity (see
    /// [`crate::collect::EitCollector::sections_evicted_for_capacity`]). A
    /// nonzero, growing count on a real feed means the collector's logical-key
    /// cap (`EpgLimits::collector_max_logical_keys`) is too small for the
    /// stream's distinct-service churn.
    #[must_use]
    pub fn collector_sections_evicted_for_capacity(&self) -> u64 {
        self.collector.sections_evicted_for_capacity()
    }

    /// Number of services evicted so far to admit a new service at
    /// `max_services` capacity (r02-W5). A nonzero, growing count on a real
    /// feed means the cap is too small for the stream's distinct-service
    /// churn.
    #[must_use]
    pub fn services_evicted_for_capacity(&self) -> u64 {
        self.services_evicted_for_capacity
    }

    /// Number of events evicted so far (each the earliest-starting event of
    /// its service at the time) to admit a new `event_id` at
    /// `max_events_per_service` capacity (r02-W5).
    #[must_use]
    pub fn events_evicted_for_capacity(&self) -> u64 {
        self.events_evicted_for_capacity
    }

    /// Feed one EIT section into the store.
    ///
    /// If a table becomes complete, its events are merged into the cache
    /// (deduplicated by `event_id`, later insertions overwrite).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::collect::CollectError`] if the section is malformed.
    pub fn feed(&mut self, bytes: &[u8]) -> CollectResult<()> {
        self.feed_with_pid(None, bytes)
    }

    /// Feed one EIT section with PID context into the store.
    pub fn feed_with_pid(&mut self, pid: Option<Pid>, bytes: &[u8]) -> CollectResult<()> {
        if let Some(completed) = self.collector.push_section_with_pid(pid, bytes)? {
            let tables = completed.tables()?;
            for table in &tables {
                let key = ServiceKey {
                    original_network_id: table.original_network_id,
                    transport_stream_id: table.transport_stream_id,
                    service_id: table.service_id,
                };
                if !self.make_room_for_service(key) {
                    continue;
                }
                let now = self.services_tick;
                let svc = self.cache.entry(key).or_default();
                self.services_touch_order.remove(&svc.last_touch);
                svc.last_touch = now;
                self.services_touch_order.insert(now, key);

                for event in &table.events {
                    let epg_event = event_to_epg(event);
                    if !svc.events.contains_key(&event.event_id)
                        && svc.events.len() >= self.max_events_per_service
                    {
                        // Evict the earliest-starting event (the one most
                        // likely already in the past) to admit a genuinely
                        // new one, instead of silently refusing every event
                        // past the first cap hit forever (r02-W5).
                        let stale_id = svc
                            .events
                            .iter()
                            .min_by(|(_, a), (_, b)| cmp_event_by_start(a, b))
                            .map(|(&id, _)| id);
                        match stale_id {
                            Some(stale_id) => {
                                svc.events.remove(&stale_id);
                                self.events_evicted_for_capacity += 1;
                            }
                            None => continue,
                        }
                    }
                    svc.events.insert(event.event_id, epg_event);
                }
            }
        }
        Ok(())
    }

    /// Get-or-create the cache entry for `key`, evicting the
    /// least-recently-touched existing service first if the cache is full
    /// and `key` is new (r02-W5). Returns `false` only when there is no
    /// entry to evict (`max_services == 0`).
    fn make_room_for_service(&mut self, key: ServiceKey) -> bool {
        self.services_tick = self.services_tick.wrapping_add(1).max(1);
        if !self.cache.contains_key(&key) && self.cache.len() >= self.max_services {
            let Some((&oldest_tick, &oldest_key)) = self.services_touch_order.iter().next() else {
                return false;
            };
            self.services_touch_order.remove(&oldest_tick);
            self.cache.remove(&oldest_key);
            self.services_evicted_for_capacity += 1;
        }
        true
    }

    /// Feed completed SDT data to attach service names.
    ///
    /// Accepts a parsed [`crate::collect::CompleteSdt`] from a
    /// [`crate::collect::SectionSetCollector`]. Subject to the same
    /// `max_services` cap as [`feed`](Self::feed) (r02-W5: previously this
    /// method ignored the cap entirely).
    pub fn feed_sdt(&mut self, sdt: &crate::collect::CompleteSdt<'_>) {
        for svc in &sdt.services {
            let key = ServiceKey {
                original_network_id: sdt.original_network_id,
                transport_stream_id: sdt.transport_stream_id,
                service_id: svc.service_id,
            };
            if !self.make_room_for_service(key) {
                continue;
            }
            let now = self.services_tick;
            let entry = self.cache.entry(key).or_default();
            self.services_touch_order.remove(&entry.last_touch);
            entry.last_touch = now;
            self.services_touch_order.insert(now, key);
            entry.service_name =
                crate::services::service_name_in(svc.descriptors.descriptors().iter().flatten());
        }
    }

    /// Feed one section as the demux emits it: an SDT section goes to
    /// `collector`, and a set it completes attaches its service names through
    /// [`feed_sdt`](Self::feed_sdt). Returns whether a complete SDT set was
    /// folded in; any other table, an invalid section or an incomplete set
    /// returns `false`, so a caller names no `table_id`.
    pub fn feed_sdt_section(
        &mut self,
        collector: &mut crate::collect::SectionSetCollector,
        pid: mpeg_ts::pid::Pid,
        bytes: &[u8],
    ) -> bool {
        if !bytes
            .first()
            .is_some_and(|&t| crate::services::is_sdt_table_id(t))
        {
            return false;
        }
        let Ok(Some(complete)) = collector.push_section_with_pid(Some(pid), bytes) else {
            return false;
        };
        if let Ok(sdt) = complete.sdt() {
            self.feed_sdt(&sdt);
        }
        true
    }

    /// Get the "now" and "next" events for a service.
    ///
    /// Searches the event list for the given service and returns the event
    /// currently on-air ("now") and the next upcoming event ("next") based
    /// on reference time `at`.
    ///
    /// "now" is the event where `at` falls within `[start, start + duration)`.
    /// "next" is the event with the earliest `start_time` strictly after `at`
    /// (not just the first such event in arbitrary iteration order).
    ///
    /// An event ending exactly at `at` is NOT considered "now" (exclusive end).
    ///
    /// Returns `(None, None)` when the service is unknown or no event matches.
    pub fn now_and_next(
        &self,
        key: ServiceKey,
        at: jiff::Timestamp,
    ) -> (Option<&EpgEvent>, Option<&EpgEvent>) {
        let Some(svc) = self.cache.get(&key) else {
            return (None, None);
        };

        let now = svc.events.values().find(|e| {
            if let (Some(start), Some(dur)) = (e.start_time, e.duration) {
                return start
                    .checked_add(dur)
                    .is_ok_and(|end| at >= start && at < end);
            }
            false
        });

        let next = svc
            .events
            .values()
            .filter(|e| {
                if let Some(start) = e.start_time {
                    start > at
                } else {
                    false
                }
            })
            .min_by_key(|e| e.start_time);

        (now, next)
    }

    /// Query events with start times in the half-open range `[from, to)`.
    ///
    /// Returns events sorted by start time (valid times first, then by
    /// event_id). Events without a decodable start time are excluded.
    #[must_use]
    pub fn schedule(
        &self,
        key: ServiceKey,
        from: jiff::Timestamp,
        to: jiff::Timestamp,
    ) -> Option<Vec<&EpgEvent>> {
        let svc = self.cache.get(&key)?;
        let mut events: Vec<&EpgEvent> = svc
            .events
            .values()
            .filter(|e| {
                if let Some(start) = e.start_time {
                    start >= from && start < to
                } else {
                    false
                }
            })
            .collect();
        events.sort_by(|a, b| cmp_event_by_start(a, b));
        Some(events)
    }

    /// Return the service name for a given key, if SDT data was fed.
    #[must_use]
    pub fn service_name(&self, key: ServiceKey) -> Option<&str> {
        self.cache.get(&key).and_then(|s| s.service_name.as_deref())
    }

    /// Iterate the [`ServiceKey`]s of every service with cached EIT data, so
    /// callers can walk the whole EPG (e.g. render a grid) without knowing the
    /// service ids in advance. Order is unspecified.
    pub fn services(&self) -> impl Iterator<Item = ServiceKey> + '_ {
        self.cache.keys().copied()
    }

    /// Return all events for a service, sorted by start time
    /// (events without a valid start time sort last, then by event_id).
    #[must_use]
    pub fn events(&self, key: ServiceKey) -> Option<Vec<&EpgEvent>> {
        let svc = self.cache.get(&key)?;
        let mut events: Vec<&EpgEvent> = svc.events.values().collect();
        events.sort_by(|a, b| cmp_event_by_start(a, b));
        Some(events)
    }

    /// Return the number of services with cached EIT data.
    #[must_use]
    pub fn service_count(&self) -> usize {
        self.cache.len()
    }

    /// Return the total number of events across all services.
    #[must_use]
    pub fn event_count(&self) -> usize {
        self.cache.values().map(|s| s.events.len()).sum()
    }

    /// Retain only services matching the given predicate.
    ///
    /// Both the event cache and the underlying collector partial state
    /// for rejected keys are removed.
    pub fn retain_services<F>(&mut self, mut keep: F)
    where
        F: FnMut(&ServiceKey) -> bool,
    {
        self.cache.retain(|key, _| keep(key));
        // Drop touch_order entries left dangling by the retain above — a
        // stale entry pointing at a now-removed key would otherwise let a
        // future capacity eviction "succeed" against a key that is already
        // gone, silently leaving the cache one over max_services.
        let cache = &self.cache;
        self.services_touch_order
            .retain(|_, key| cache.contains_key(key));
        self.collector.retain_logical(|lk| {
            keep(&ServiceKey {
                original_network_id: lk.original_network_id,
                transport_stream_id: lk.transport_stream_id,
                service_id: lk.service_id,
            })
        });
    }

    /// Clear all cached EIT data and reset the internal collector.
    pub fn clear(&mut self) {
        self.collector.clear();
        self.cache.clear();
        self.services_touch_order.clear();
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for EpgStore {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.cache.len()))?;
        for (key, svc) in &self.cache {
            let data = ServiceData {
                service_name: svc.service_name.clone(),
                events: {
                    let mut evts: Vec<EpgEvent> = svc.events.values().cloned().collect();
                    evts.sort_by(cmp_event_by_start);
                    evts
                },
            };
            let key_str = format!(
                "{}-{}-{}",
                key.original_network_id, key.transport_stream_id, key.service_id
            );
            m.serialize_entry(&key_str, &data)?;
        }
        m.end()
    }
}

fn cmp_event_by_start(a: &EpgEvent, b: &EpgEvent) -> core::cmp::Ordering {
    match (a.start_time, b.start_time) {
        (Some(at), Some(bt)) => at.cmp(&bt).then_with(|| a.event_id.cmp(&b.event_id)),
        (Some(_), None) => core::cmp::Ordering::Less,
        (None, Some(_)) => core::cmp::Ordering::Greater,
        (None, None) => a.event_id.cmp(&b.event_id),
    }
}

fn event_to_epg(e: &crate::collect::CompleteEitEvent<'_>) -> EpgEvent {
    EpgEvent::from_decoded(
        e.event_id,
        e.start_time(),
        e.duration(),
        e.running_status,
        e.free_ca_mode,
        e.descriptors.descriptors(),
    )
}

fn extract_short_event(
    descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
) -> (Option<String>, Option<String>) {
    for desc in descriptors.iter().flatten() {
        if let crate::descriptors::AnyDescriptor::ShortEvent(se) = desc {
            return (
                Some(se.event_name.decode().into_owned()),
                Some(se.text.decode().into_owned()),
            );
        }
    }
    (None, None)
}

struct ExtendedFragment {
    descriptor_number: u8,
    text: String,
    items: Vec<ExtendedItem>,
}

struct ExtendedLanguageGroup {
    language_code: crate::text::LangCode,
    fragments: Vec<ExtendedFragment>,
}

/// Group `extended_event_descriptor` fragments by `ISO_639_language_code`
/// (EN 300 468 §6.2.15), in first-seen wire order, then sort each language's
/// own fragments by `descriptor_number` and concatenate. A bilingual event
/// interleaves both languages' fragments in wire order (fr#0, en#0, fr#1,
/// en#1, ...) — grouping by language first is required so
/// `descriptor_number` sorting never mixes two languages' text into one
/// string (r02-W4).
fn extract_extended(
    descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
) -> Vec<ExtendedEventLanguage> {
    use crate::descriptors::AnyDescriptor;

    let mut groups: Vec<ExtendedLanguageGroup> = Vec::new();

    for d in descriptors.iter() {
        let Ok(AnyDescriptor::ExtendedEvent(ee)) = d else {
            continue;
        };
        let text = ee.text.decode().into_owned();
        let items: Vec<ExtendedItem> = ee
            .items
            .iter()
            .map(|i| ExtendedItem {
                description: i.description.decode().into_owned(),
                item: i.value.decode().into_owned(),
            })
            .collect();
        if text.is_empty() && items.is_empty() {
            continue;
        }
        let fragment = ExtendedFragment {
            descriptor_number: ee.descriptor_number,
            text,
            items,
        };
        match groups
            .iter_mut()
            .find(|group| group.language_code == ee.language_code)
        {
            Some(group) => group.fragments.push(fragment),
            None => groups.push(ExtendedLanguageGroup {
                language_code: ee.language_code,
                fragments: vec![fragment],
            }),
        }
    }

    groups
        .into_iter()
        .map(|mut group| {
            // Sort by descriptor_number per EN 300 468 §6.2.15.
            group.fragments.sort_by_key(|f| f.descriptor_number);
            let text: String = group.fragments.iter().map(|f| f.text.as_str()).collect();
            let items: Vec<ExtendedItem> =
                group.fragments.into_iter().flat_map(|f| f.items).collect();
            ExtendedEventLanguage {
                language_code: group.language_code,
                text,
                items,
            }
        })
        .collect()
}

fn extract_content(
    descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
) -> Vec<ContentNibble> {
    for desc in descriptors.iter().flatten() {
        if let crate::descriptors::AnyDescriptor::Content(ct) = desc {
            return ct
                .entries
                .iter()
                .map(|e| ContentNibble {
                    level_1: e.nibble_1,
                    level_2: e.nibble_2,
                    user: e.user_byte,
                })
                .collect();
        }
    }
    Vec::new()
}

fn extract_ratings(
    descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
) -> Vec<Rating> {
    for desc in descriptors.iter().flatten() {
        if let crate::descriptors::AnyDescriptor::ParentalRating(pr) = desc {
            return pr
                .entries
                .iter()
                .map(|e| Rating {
                    country: e.country_code.as_str().into_owned(),
                    value: e.rating,
                })
                .collect();
        }
    }
    Vec::new()
}

fn extract_crids(
    descriptors: &[crate::Result<crate::descriptors::AnyDescriptor<'_>>],
) -> Vec<Crid> {
    use crate::descriptors::content_identifier::CridLocation;
    for desc in descriptors.iter().flatten() {
        if let crate::descriptors::AnyDescriptor::ContentIdentifier(ci) = desc {
            return ci
                .entries
                .iter()
                .filter_map(|e| match e.location {
                    CridLocation::Inline(bytes) => {
                        let s = String::from_utf8_lossy(bytes).into_owned();
                        Some(Crid {
                            crid_type: e.crid_type,
                            crid: s,
                        })
                    }
                    _ => None,
                })
                .collect();
        }
    }
    Vec::new()
}

/// The present event of a tracked service, as signalled by the EIT
/// present/following table (ETSI EN 300 468 §5.2.4).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentEvent {
    /// `service_id` of the EIT section the event came from
    /// (`table_id_extension`).
    pub service_id: u16,
    /// The decoded present event.
    pub event: EpgEvent,
}

/// A detected change to a tracked service's present event.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentEventChange {
    /// The first present event observed — there is no earlier programme to
    /// transition from.
    Baseline(PresentEvent),
    /// The present event changed to a different `event_id`.
    Transition {
        /// `event_id` that was present before this change.
        previous_event_id: u16,
        /// The newly present event.
        current: PresentEvent,
    },
}

/// Tracks one service's EIT present event and reports each programme
/// boundary.
///
/// Only present/following **actual** sections (`table_id` `0x4E`) carrying
/// the tracked `service_id` are considered (EN 300 468 §5.2.4,
/// `private/specs-verified/dvb/dvb-si/tables/en_300_468/7-event-information-section.md`).
/// The present event is the one with `running_status == Running`
/// (EN 300 468 Table 6,
/// `private/specs-verified/dvb/dvb-si/enums/en_300_468/running_status.md`), identified by that field
/// rather than by position in the event loop. A section naming the same
/// `event_id` again changes nothing — neither a repeated section nor a
/// re-versioned copy of the same event is a programme boundary.
///
/// An event signalled with any other `running_status` — `undefined` (value 0)
/// included — is not tracked, so a service that never marks an event
/// `running` produces no change at all rather than a guess by position.
///
/// EIT layout: ETSI EN 300 468 §5.2.4 Table 7
/// (`private/specs-verified/dvb/dvb-si/tables/en_300_468/7-event-information-section.md`);
/// `running_status`: Table 6
/// (`private/specs-verified/dvb/dvb-si/enums/en_300_468/running_status.md`).
///
/// Two entry points feed the tracker:
///
/// * [`on_section`](Self::on_section) returns the change for a section the
///   caller already has, without buffering it.
/// * [`feed_ts`](Self::feed_ts) (feature `ts`) consumes MPEG-2 TS bytes at
///   any alignment and in 188-byte, 192-byte M2TS or 204-byte framing
///   (`mpeg_ts::resync::TsResync`), demuxes the EIT PID, and queues each
///   detected change for [`poll_change`](Self::poll_change). The queue holds
///   at most the `queue_cap` passed to [`new`](Self::new) changes; past that the oldest is
///   dropped and counted in [`changes_dropped`](Self::changes_dropped).
///
/// `SiDemux`'s version gate suppresses repeated sections, so a steady
/// carousel produces no events after the first.
pub struct PresentEventTracker {
    service_id: u16,
    last_event_id: Option<u16>,
    current: Option<PresentEvent>,
    pending: VecDeque<PresentEventChange>,
    changes_dropped: u64,
    #[cfg(feature = "ts")]
    queue_cap: core::num::NonZeroUsize,
    #[cfg(feature = "ts")]
    si_demux: crate::demux::SiDemux,
    #[cfg(feature = "ts")]
    resync: mpeg_ts::resync::TsResync,
    #[cfg(feature = "ts")]
    packets: Vec<[u8; mpeg_ts::ts::TS_PACKET_SIZE]>,
}

impl core::fmt::Debug for PresentEventTracker {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PresentEventTracker")
            .field("service_id", &self.service_id)
            .field("last_event_id", &self.last_event_id)
            .field("current", &self.current)
            .field("pending", &self.pending)
            .field("changes_dropped", &self.changes_dropped)
            .finish()
    }
}

impl PresentEventTracker {
    /// Track `service_id` (`table_id_extension` of its EIT p/f table).
    /// `queue_cap` bounds the changes [`feed_ts`](Self::feed_ts) retains for
    /// [`poll_change`](Self::poll_change) (the oldest is dropped past it),
    /// `gate_capacity` bounds the section gate of the demux that feeds it and
    /// `resync` says how [`feed_ts`](Self::feed_ts) locks onto a byte stream.
    #[must_use]
    pub fn new(
        service_id: u16,
        #[cfg(feature = "ts")] queue_cap: core::num::NonZeroUsize,
        #[cfg(feature = "ts")] gate_capacity: core::num::NonZeroUsize,
        #[cfg(feature = "ts")] resync: mpeg_ts::resync::ResyncConfig,
    ) -> Self {
        Self {
            service_id,
            last_event_id: None,
            current: None,
            pending: VecDeque::new(),
            changes_dropped: 0,
            #[cfg(feature = "ts")]
            queue_cap,
            #[cfg(feature = "ts")]
            si_demux: crate::demux::SiDemux::new(
                crate::demux::SiDemuxConfig::new(gate_capacity)
                    .with_dvb_si_pids(false)
                    .with_pid(crate::tables::eit::PID),
            ),
            #[cfg(feature = "ts")]
            resync: mpeg_ts::resync::TsResync::new(resync),
            #[cfg(feature = "ts")]
            packets: Vec::new(),
        }
    }

    /// Inspect one complete EIT section, updating the tracked present event.
    ///
    /// Returns the change this section established, or `None` when it is not
    /// a present/following actual section for the tracked service, carries no
    /// running event, or names the same `event_id` as the current one.
    pub fn on_section(
        &mut self,
        section: &crate::tables::eit::EitSection<'_>,
    ) -> Option<PresentEventChange> {
        if section.kind != crate::tables::eit::EitKind::PresentFollowingActual
            || section.service_id != self.service_id
        {
            return None;
        }
        let present = section
            .events
            .iter()
            .find(|e| e.running_status == RunningStatus::Running)?;
        let event_id = present.event_id;
        if self.last_event_id == Some(event_id) {
            return None;
        }
        let present_event = PresentEvent {
            service_id: section.service_id,
            event: EpgEvent::from_eit_event(present),
        };
        let change = match self.last_event_id {
            None => PresentEventChange::Baseline(present_event.clone()),
            Some(previous_event_id) => PresentEventChange::Transition {
                previous_event_id,
                current: present_event.clone(),
            },
        };
        self.last_event_id = Some(event_id);
        self.current = Some(present_event);
        Some(change)
    }

    /// Feed MPEG-2 TS bytes, queuing each detected change for
    /// [`poll_change`](Self::poll_change).
    ///
    /// Packet alignment is recovered by `mpeg_ts::resync::TsResync`: the
    /// stream may start mid-packet or after junk, use 188-byte, 192-byte M2TS
    /// or 204-byte framing, and split packets anywhere across calls. Bytes
    /// the resynchroniser discards carry no recoverable section and are not
    /// reported.
    #[cfg(feature = "ts")]
    pub fn feed_ts(&mut self, chunk: &[u8]) {
        let mut packets = core::mem::take(&mut self.packets);
        packets.clear();
        self.resync.feed_into(chunk, &mut packets);
        drop(self.resync.take_losses());
        let mut events = Vec::new();
        for packet in &packets {
            events.clear();
            events.extend(self.si_demux.feed(packet));
            for event in &events {
                if let Ok(crate::tables::AnyTableSection::EitSection(section)) =
                    event.table_section()
                    && let Some(change) = self.on_section(&section)
                {
                    self.queue(change);
                }
            }
        }
        self.packets = packets;
    }

    #[cfg(feature = "ts")]
    fn queue(&mut self, change: PresentEventChange) {
        if self.pending.len() >= self.queue_cap.get() {
            self.pending.pop_front();
            self.changes_dropped += 1;
        }
        self.pending.push_back(change);
    }

    /// Take the oldest change queued by [`feed_ts`](Self::feed_ts).
    #[must_use]
    pub fn poll_change(&mut self) -> Option<PresentEventChange> {
        self.pending.pop_front()
    }

    /// Changes dropped because the queue was full.
    #[must_use]
    pub fn changes_dropped(&self) -> u64 {
        self.changes_dropped
    }

    /// The most recently observed present event, if any.
    #[must_use]
    pub fn current(&self) -> Option<&PresentEvent> {
        self.current.as_ref()
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "ts")]
    const TEST_QUEUE_CAP: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(15);
    const TEST_MAX_PARTIAL_KEYS: core::num::NonZeroUsize =
        core::num::NonZeroUsize::MIN.saturating_add(255);

    fn test_limits() -> EpgLimits {
        EpgLimits {
            max_services: 1024,
            max_events_per_service: 8192,
            collector_max_logical_keys: 1024 * EIT_LOGICAL_KEYS_PER_SERVICE,
        }
    }

    #[cfg(feature = "ts")]
    fn test_resync() -> mpeg_ts::resync::ResyncConfig {
        mpeg_ts::resync::ResyncConfig::standard()
            .with_confirmations(
                core::num::NonZeroUsize::MIN
                    .saturating_add(mpeg_ts::resync::LOCK_CONFIRMATIONS - 1),
            )
            .with_strides(&mpeg_ts::resync::PacketStride::ALL)
            .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow)
    }

    use super::*;
    use broadcast_core::Serialize;
    use jiff::Timestamp;

    fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8, s: i8) -> Timestamp {
        jiff::tz::TimeZone::UTC
            .to_timestamp(jiff::civil::date(y, mo, d).at(h, mi, s, 0))
            .unwrap()
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// Build the bytes of a minimal short_event_descriptor.
    fn short_event_bytes(name: &[u8], text: &[u8]) -> Vec<u8> {
        let lang = b"eng";
        let mut v = Vec::new();
        v.push(0x4Du8); // tag
        v.push((3 + 1 + name.len() + 1 + text.len()) as u8); // length
        v.extend_from_slice(lang);
        v.push(name.len() as u8);
        v.extend_from_slice(name);
        v.push(text.len() as u8);
        v.extend_from_slice(text);
        v
    }

    /// Build the bytes of a minimal EIT present/following section
    fn serialize_eit(eit: &crate::tables::eit::EitSection<'_>) -> Vec<u8> {
        let mut buf = vec![0u8; eit.serialized_len()];
        eit.serialize_into(&mut buf).unwrap();
        buf
    }

    /// Build start-time raw bytes (16-bit MJD + 24-bit BCD) for a given
    /// year/month/day/hour.
    fn start_raw(year: i32, month: u32, day: u32, hour: u32) -> [u8; 5] {
        let mjd = mjd_approx(year, month, day);
        let mjd_bytes = mjd.to_be_bytes();
        let bcd_hour = ((hour / 10 * 16) + (hour % 10)) as u8;
        [
            mjd_bytes[0],
            mjd_bytes[1],
            bcd_hour,
            0, // minute BCD
            0, // second BCD
        ]
    }

    /// Quick MJD approximation for test dates (2026-06-10 = MJD 61785).
    fn mjd_approx(year: i32, month: u32, day: u32) -> u16 {
        assert!(
            (year, month, day) == (2026, 6, 10),
            "mjd_approx only supports 2026-06-10"
        );
        61785
    }

    /// Build content_descriptor (tag 0x54) wire bytes.
    fn content_descriptor_bytes(entries: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut v = vec![0x54u8, (entries.len() * 2) as u8];
        for &(n1, n2, u) in entries {
            v.push((n1 << 4) | n2);
            v.push(u);
        }
        v
    }

    /// Build parental_rating_descriptor (tag 0x55) wire bytes.
    fn parental_rating_bytes(entries: &[([u8; 3], u8)]) -> Vec<u8> {
        let mut v = vec![0x55u8, (entries.len() * 4) as u8];
        for (country, rating) in entries {
            v.extend_from_slice(country);
            v.push(*rating);
        }
        v
    }

    /// Build content_identifier_descriptor (tag 0x76) wire bytes with inline
    /// CRIDs.
    fn content_identifier_bytes(entries: &[(u8, &[u8])]) -> Vec<u8> {
        let body_len: usize = entries.iter().map(|(_, data)| 2 + data.len()).sum();
        let mut v = vec![0x76u8, body_len as u8];
        for (crid_type, data) in entries {
            v.push(crid_type << 2); // location=0b00 inline
            v.push(data.len() as u8);
            v.extend_from_slice(data);
        }
        v
    }

    // ------------------------------------------------------------------
    // Basic tests
    // ------------------------------------------------------------------

    #[test]
    fn new_store_is_empty() {
        let store = EpgStore::new(test_limits());
        assert_eq!(store.service_count(), 0);
        assert_eq!(store.event_count(), 0);
    }

    #[test]
    fn rating_minimum_age_is_value_plus_three_for_0x01_to_0x0f() {
        let rating = |value| Rating {
            country: "GBR".into(),
            value,
        };
        assert_eq!(rating(0x01).minimum_age(), Some(4));
        assert_eq!(rating(0x08).minimum_age(), Some(11));
        assert_eq!(rating(0x0F).minimum_age(), Some(18));
        assert_eq!(rating(0x00).minimum_age(), None);
        assert_eq!(rating(0x10).minimum_age(), None);
        assert_eq!(rating(0xFF).minimum_age(), None);
    }

    #[test]
    fn content_nibble_genre_name_uses_both_levels() {
        use crate::descriptors::content::content_genre_name;

        let general = ContentNibble {
            level_1: 0x1,
            level_2: 0x0,
            user: 0,
        };
        assert_eq!(general.genre_name(), content_genre_name(0x1, 0x0));
        assert_eq!(general.genre_name(), "movie/drama (general)");

        let comedy = ContentNibble {
            level_1: 0x1,
            level_2: 0x4,
            user: 0,
        };
        assert_eq!(comedy.genre_name(), content_genre_name(0x1, 0x4));
        assert_eq!(comedy.genre_name(), "comedy");
        assert!(!comedy.genre_name().is_empty());
    }

    #[test]
    fn feed_empty_is_error() {
        let mut store = EpgStore::new(test_limits());
        assert!(matches!(
            store.feed(&[]),
            Err(crate::collect::CollectError::Section(..))
        ));
    }

    #[test]
    fn now_and_next_no_data_returns_none() {
        let store = EpgStore::new(test_limits());
        let now = Timestamp::now();
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        assert_eq!(store.now_and_next(key, now), (None, None));
    }

    #[test]
    fn service_key_ordering() {
        let a = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 2,
            service_id: 100,
        };
        let b = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 2,
            service_id: 200,
        };
        assert!(a < b);
    }

    fn empty_event(
        id: u16,
        start: Option<jiff::Timestamp>,
        dur: Option<core::time::Duration>,
    ) -> EpgEvent {
        EpgEvent {
            event_id: id,
            start_time: start,
            duration: dur,
            running_status: RunningStatus::Undefined,
            free_ca_mode: false,
            event_name: None,
            event_text: None,
            extended_text: None,
            extended_items: Vec::new(),
            extended_by_language: Vec::new(),
            content_nibbles: Vec::new(),
            ratings: Vec::new(),
            crids: Vec::new(),
        }
    }

    #[test]
    fn events_sorts_valid_before_invalid() {
        let valid = empty_event(
            1,
            Some(Timestamp::now()),
            Some(core::time::Duration::from_secs(3600)),
        );
        let invalid = empty_event(2, None, None);

        let mut events = [&invalid, &valid];
        events.sort_by(|a, b| cmp_event_by_start(a, b));
        assert_eq!(events[0].event_id, 1);
        assert_eq!(events[1].event_id, 2);
    }

    // ------------------------------------------------------------------
    // §6.2.15 extended event text chaining
    // ------------------------------------------------------------------

    #[test]
    fn extended_text_chaining_per_spec_6_2_15() {
        use crate::descriptors::AnyDescriptor;
        use crate::descriptors::extended_event::ExtendedEventDescriptor;
        use crate::text::{DvbText, LangCode};

        // Fragment 1: descriptor_number=2, last_descriptor_number=3
        // "The quick " + item ("Director", "Alice")
        let frag1 = ExtendedEventDescriptor {
            descriptor_number: 2,
            last_descriptor_number: 3,
            language_code: LangCode::new(*b"eng"),
            items: vec![crate::descriptors::extended_event::ExtendedEventItem {
                description: DvbText::new(b"Director"),
                value: DvbText::new(b"Alice"),
            }],
            text: DvbText::new(b"The quick "),
        };

        // Fragment 2: descriptor_number=0, last_descriptor_number=3
        // "brown fox" + item ("Year", "2026")
        let frag2 = ExtendedEventDescriptor {
            descriptor_number: 0,
            last_descriptor_number: 3,
            language_code: LangCode::new(*b"eng"),
            items: vec![crate::descriptors::extended_event::ExtendedEventItem {
                description: DvbText::new(b"Year"),
                value: DvbText::new(b"2026"),
            }],
            text: DvbText::new(b"brown fox"),
        };

        // Fragment 3: descriptor_number=3, last_descriptor_number=3
        // "jumps." + no items
        let frag3 = ExtendedEventDescriptor {
            descriptor_number: 3,
            last_descriptor_number: 3,
            language_code: LangCode::new(*b"eng"),
            items: vec![],
            text: DvbText::new(b"jumps."),
        };

        // Fragment 4: descriptor_number=1, last_descriptor_number=3
        // empty text + item ("Genre", "Thriller") — dropped by the chaining
        // helper (text is empty but items present → included)
        let frag4 = ExtendedEventDescriptor {
            descriptor_number: 1,
            last_descriptor_number: 3,
            language_code: LangCode::new(*b"eng"),
            items: vec![crate::descriptors::extended_event::ExtendedEventItem {
                description: DvbText::new(b"Genre"),
                value: DvbText::new(b"Thriller"),
            }],
            text: DvbText::new(b""),
        };

        // Feed fragments out of order via AnyDescriptor.
        let descriptors: Vec<crate::Result<AnyDescriptor<'_>>> = vec![
            Ok(AnyDescriptor::ExtendedEvent(frag1)), // dn=2
            Ok(AnyDescriptor::ExtendedEvent(frag4)), // dn=1
            Ok(AnyDescriptor::ExtendedEvent(frag3)), // dn=3
            Ok(AnyDescriptor::ExtendedEvent(frag2)), // dn=0
        ];

        let groups = extract_extended(&descriptors);
        assert_eq!(groups.len(), 1, "single language collapses to one group");
        let group = &groups[0];
        assert_eq!(group.language_code, LangCode::new(*b"eng"));
        let (text, items) = (Some(group.text.as_str()), group.items.as_slice());

        // Text concatenated in descriptor_number order: 0,1,2,3
        assert_eq!(text, Some("brown foxThe quick jumps."));

        // Items accumulated in descriptor_number order: dn=0 ("Year"/"2026"),
        // dn=1 ("Genre"/"Thriller"), dn=2 ("Director"/"Alice"), dn=3 (none)
        assert_eq!(items.len(), 3);
        assert_eq!(
            items[0],
            ExtendedItem {
                description: "Year".into(),
                item: "2026".into()
            }
        );
        assert_eq!(
            items[1],
            ExtendedItem {
                description: "Genre".into(),
                item: "Thriller".into()
            }
        );
        assert_eq!(
            items[2],
            ExtendedItem {
                description: "Director".into(),
                item: "Alice".into()
            }
        );
    }

    /// Regression for r02-W4: a bilingual event's `extended_event_descriptor`
    /// fragments are interleaved in wire order (fr#0, en#0, fr#1, en#1).
    /// Sorting by `descriptor_number` alone — with no grouping by
    /// `ISO_639_language_code` — would mix the two languages' text into one
    /// string.
    #[test]
    fn extended_text_groups_by_language_instead_of_interleaving() {
        use crate::descriptors::AnyDescriptor;
        use crate::descriptors::extended_event::ExtendedEventDescriptor;
        use crate::text::{DvbText, LangCode};

        fn frag(
            lang: &[u8; 3],
            dn: u8,
            last_dn: u8,
            text: &'static [u8],
        ) -> ExtendedEventDescriptor<'static> {
            ExtendedEventDescriptor {
                descriptor_number: dn,
                last_descriptor_number: last_dn,
                language_code: LangCode::new(*lang),
                items: vec![],
                text: DvbText::new(text),
            }
        }

        // Wire order: fr#0, en#0, fr#1, en#1.
        let descriptors: Vec<crate::Result<AnyDescriptor<'_>>> = vec![
            Ok(AnyDescriptor::ExtendedEvent(frag(
                b"fra",
                0,
                1,
                b"Bonjour ",
            ))),
            Ok(AnyDescriptor::ExtendedEvent(frag(b"eng", 0, 1, b"Hello "))),
            Ok(AnyDescriptor::ExtendedEvent(frag(
                b"fra",
                1,
                1,
                b"le monde",
            ))),
            Ok(AnyDescriptor::ExtendedEvent(frag(b"eng", 1, 1, b"world"))),
        ];

        let groups = extract_extended(&descriptors);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].language_code, LangCode::new(*b"fra"));
        assert_eq!(groups[0].text, "Bonjour le monde");
        assert_eq!(groups[1].language_code, LangCode::new(*b"eng"));
        assert_eq!(groups[1].text, "Hello world");
    }

    // ------------------------------------------------------------------
    // now_and_next boundary correctness
    // ------------------------------------------------------------------

    #[test]
    fn now_and_next_event_boundary() {
        let t1000 = utc(2026, 6, 10, 10, 0, 0);
        let t1100 = utc(2026, 6, 10, 11, 0, 0);
        let t1200 = utc(2026, 6, 10, 12, 0, 0);

        // Event 1: 10:00-11:00
        // Event 2: 12:00-13:00
        let sec = core::time::Duration::from_secs(3600);
        let ev1 = EpgEvent {
            event_id: 1,
            start_time: Some(t1000),
            duration: Some(sec),
            running_status: RunningStatus::Undefined,
            free_ca_mode: false,
            event_name: Some("Event 1".into()),
            event_text: None,
            extended_text: None,
            extended_items: vec![],
            extended_by_language: Vec::new(),
            content_nibbles: vec![],
            ratings: vec![],
            crids: vec![],
        };
        let ev2 = EpgEvent {
            event_id: 2,
            start_time: Some(t1200),
            duration: Some(sec),
            running_status: RunningStatus::Undefined,
            free_ca_mode: false,
            event_name: Some("Event 2".into()),
            event_text: None,
            extended_text: None,
            extended_items: vec![],
            extended_by_language: Vec::new(),
            content_nibbles: vec![],
            ratings: vec![],
            crids: vec![],
        };

        // Set up store manually (bypass feed).
        let mut store = EpgStore::new(test_limits());
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let svc = store.cache.entry(key).or_default();
        svc.events.insert(1, ev1);
        svc.events.insert(2, ev2);

        // At 10:30 — now=Event 1, next=Event 2
        let at = utc(2026, 6, 10, 10, 30, 0);
        let (now, next) = store.now_and_next(key, at);
        assert_eq!(now.unwrap().event_id, 1);
        assert_eq!(next.unwrap().event_id, 2);

        // At 11:00 exactly — event 1 just ended (exclusive end),
        // now=None, next=Event 2
        let (now, next) = store.now_and_next(key, t1100);
        assert!(now.is_none(), "event ending at query time must NOT be now");
        assert_eq!(next.unwrap().event_id, 2);

        // At 12:00 exactly — now=Event 2 (start == at, inclusive start),
        // next=None
        let (now, next) = store.now_and_next(key, t1200);
        assert_eq!(now.unwrap().event_id, 2);
        assert!(next.is_none());
    }

    // ------------------------------------------------------------------
    // now_and_next: earliest-future-event selection (not arbitrary order)
    // ------------------------------------------------------------------

    #[test]
    fn now_and_next_returns_earliest_future_event() {
        // Build a service with events out of insertion order:
        // Event 14:00 inserted first, Event 12:00 second, Event 16:00 third.
        // Query at 10:00 — "next" must be Event 12:00 (earliest future),
        // not Event 14:00 (which would win if the code used arbitrary
        // HashMap iteration order).
        let t1200 = utc(2026, 6, 10, 12, 0, 0);
        let t1400 = utc(2026, 6, 10, 14, 0, 0);
        let t1600 = utc(2026, 6, 10, 16, 0, 0);
        let t1000 = utc(2026, 6, 10, 10, 0, 0);

        let sec = core::time::Duration::from_secs(3600);

        fn named_event(
            id: u16,
            start: jiff::Timestamp,
            dur: core::time::Duration,
            name: &str,
        ) -> EpgEvent {
            EpgEvent {
                event_id: id,
                start_time: Some(start),
                duration: Some(dur),
                running_status: RunningStatus::Undefined,
                free_ca_mode: false,
                event_name: Some(name.into()),
                event_text: None,
                extended_text: None,
                extended_items: vec![],
                extended_by_language: Vec::new(),
                content_nibbles: vec![],
                ratings: vec![],
                crids: vec![],
            }
        }

        let mut store = EpgStore::new(test_limits());
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let svc = store.cache.entry(key).or_default();
        // Insert out of order — 14:00 first, 12:00 second, 16:00 third
        svc.events.insert(3, named_event(3, t1400, sec, "Event 14"));
        svc.events.insert(1, named_event(1, t1200, sec, "Event 12"));
        svc.events.insert(2, named_event(2, t1600, sec, "Event 16"));

        // "next" at 10:00 must be the earliest future — event 1 at 12:00
        let (_now, next) = store.now_and_next(key, t1000);
        let next = next.expect("next event must exist");
        assert_eq!(
            next.event_id, 1,
            "next must be earliest future event (12:00), not first in iteration order"
        );
    }

    // ------------------------------------------------------------------
    // extract_content / extract_ratings / extract_crids through feed
    // ------------------------------------------------------------------

    #[test]
    fn extract_content_ratings_crids_through_feed() {
        let content = content_descriptor_bytes(&[(3, 1, 0xAA), (4, 2, 0xBB)]);
        let ratings = parental_rating_bytes(&[(*b"FRA", 0x05), (*b"GBR", 0x01)]);
        let crids = content_identifier_bytes(&[
            (0x01, b"crid://bbc.co.uk/prog123"),
            (0x03, b"crid://bbc.co.uk/rec456"),
        ]);

        let mut descriptors = Vec::new();
        descriptors.extend_from_slice(&content);
        descriptors.extend_from_slice(&ratings);
        descriptors.extend_from_slice(&crids);

        let sr = start_raw(2026, 6, 10, 10);
        let eit = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            100,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                1,
                sr,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&descriptors),
            )],
        ));

        let mut store = EpgStore::new(test_limits());
        store.feed(&eit).unwrap();

        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let events = store.events(key).unwrap();
        assert_eq!(events.len(), 1);
        let ev = &events[0];

        assert_eq!(ev.content_nibbles.len(), 2);
        assert_eq!(
            ev.content_nibbles[0],
            ContentNibble {
                level_1: 3,
                level_2: 1,
                user: 0xAA
            }
        );
        assert_eq!(
            ev.content_nibbles[1],
            ContentNibble {
                level_1: 4,
                level_2: 2,
                user: 0xBB
            }
        );

        assert_eq!(ev.ratings.len(), 2);
        assert_eq!(ev.ratings[0].country, "FRA");
        assert_eq!(ev.ratings[0].value, 0x05);
        assert_eq!(ev.ratings[1].country, "GBR");
        assert_eq!(ev.ratings[1].value, 0x01);

        assert_eq!(ev.crids.len(), 1 + 1); // one item of content + one recommendation
        assert_eq!(ev.crids[0].crid_type, CridType::ItemOfContent);
        assert_eq!(ev.crids[0].crid, "crid://bbc.co.uk/prog123");
        assert_eq!(ev.crids[1].crid_type, CridType::Recommendation);
        assert_eq!(ev.crids[1].crid, "crid://bbc.co.uk/rec456");
    }

    #[test]
    fn extract_service_name_through_feed_sdt() {
        use crate::collect::SectionSetCollector;

        // Build a service_descriptor (tag 0x48) with provider="BBC", service_name="BBC ONE HD"
        let svc_desc = {
            let provider = b"BBC";
            let name = b"BBC ONE HD";
            let mut v = vec![0x48u8, (1 + 1 + provider.len() + 1 + name.len()) as u8];
            v.push(0x01); // service_type = TV SD
            v.push(provider.len() as u8);
            v.extend_from_slice(provider);
            v.push(name.len() as u8);
            v.extend_from_slice(name);
            v
        };

        // Build an SDT section (table_id 0x42) with one service.
        let sdt_bytes = {
            let dll = svc_desc.len() as u16;
            // Service entry: 5 bytes header + descriptors
            let svc_entry_len = 5 + dll as usize;
            // Section: 3 (header) + 5 (ext) + 3 (post_ext) = 11 + svc + 4 (crc)
            let section_length: u16 = 5 + 3 + svc_entry_len as u16 + 4;
            let mut buf = vec![0u8; 3 + section_length as usize];
            buf[0] = 0x42; // SDT actual
            buf[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
            buf[2] = (section_length & 0xFF) as u8;
            buf[3..5].copy_from_slice(&1u16.to_be_bytes()); // ts_id
            buf[5] = 0xC1; // version=0, cni=1
            buf[6] = 0; // section_number
            buf[7] = 0; // last_section_number
            buf[8..10].copy_from_slice(&1u16.to_be_bytes()); // original_network_id
            buf[10] = 0xFF; // reserved

            // Service entry
            let off = 11;
            buf[off..off + 2].copy_from_slice(&100u16.to_be_bytes()); // service_id=100
            buf[off + 2] = 0xFC; // flags
            buf[off + 3] = ((dll >> 8) as u8) & 0x0F;
            buf[off + 4] = (dll & 0xFF) as u8;
            buf[off + 5..off + 5 + svc_desc.len()].copy_from_slice(&svc_desc);

            // CRC
            let crc_off = buf.len() - 4;
            let crc = broadcast_common::crc32_mpeg2::compute(&buf[..crc_off]);
            buf[crc_off..].copy_from_slice(&crc.to_be_bytes());
            buf
        };

        let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
        let complete = collector.push_section(&sdt_bytes).unwrap().unwrap();
        let sdt = complete.sdt().unwrap();

        let mut store = EpgStore::new(test_limits());
        store.feed_sdt(&sdt);

        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        assert_eq!(store.service_name(key), Some("BBC ONE HD"));
        assert_eq!(store.service_count(), 1);
    }

    /// Regression for r02-W5: `feed_sdt` used to insert into `cache` with no
    /// `max_services` check at all, unlike `feed`/`feed_with_pid`. A stream
    /// that rotates service_id via SDT alone (no EIT) could grow the cache
    /// without bound.
    #[test]
    fn feed_sdt_respects_max_services_cap() {
        use crate::collect::SectionSetCollector;

        fn sdt_section(service_id: u16, name: &[u8]) -> Vec<u8> {
            let svc_desc = {
                let mut v = vec![0x48u8, (1 + 1 + name.len()) as u8];
                v.push(0x01); // service_type = TV SD
                v.push(0); // provider_name_length = 0
                v.push(name.len() as u8);
                v.extend_from_slice(name);
                v
            };
            let dll = svc_desc.len() as u16;
            let svc_entry_len = 5 + dll as usize;
            let section_length: u16 = 5 + 3 + svc_entry_len as u16 + 4;
            let mut buf = vec![0u8; 3 + section_length as usize];
            buf[0] = 0x42;
            buf[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
            buf[2] = (section_length & 0xFF) as u8;
            buf[3..5].copy_from_slice(&1u16.to_be_bytes()); // ts_id
            buf[5] = 0xC1;
            buf[6] = 0;
            buf[7] = 0;
            buf[8..10].copy_from_slice(&1u16.to_be_bytes()); // original_network_id
            buf[10] = 0xFF;
            let off = 11;
            buf[off..off + 2].copy_from_slice(&service_id.to_be_bytes());
            buf[off + 2] = 0xFC;
            buf[off + 3] = ((dll >> 8) as u8) & 0x0F;
            buf[off + 4] = (dll & 0xFF) as u8;
            buf[off + 5..off + 5 + svc_desc.len()].copy_from_slice(&svc_desc);
            let crc_off = buf.len() - 4;
            let crc = broadcast_common::crc32_mpeg2::compute(&buf[..crc_off]);
            buf[crc_off..].copy_from_slice(&crc.to_be_bytes());
            buf
        }

        fn feed_one(store: &mut EpgStore, service_id: u16, name: &[u8]) {
            let bytes = sdt_section(service_id, name);
            let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
            let complete = collector.push_section(&bytes).unwrap().unwrap();
            store.feed_sdt(&complete.sdt().unwrap());
        }

        let mut store = EpgStore::new(EpgLimits {
            max_services: 2,
            ..test_limits()
        });
        feed_one(&mut store, 100, b"A");
        feed_one(&mut store, 200, b"B");
        assert_eq!(store.service_count(), 2);

        // A 3rd distinct service via SDT alone must respect the cap too.
        feed_one(&mut store, 300, b"C");
        assert_eq!(
            store.service_count(),
            2,
            "feed_sdt must respect max_services, not grow the cache unbounded"
        );
        assert_eq!(store.services_evicted_for_capacity(), 1);
    }

    // ------------------------------------------------------------------
    // Version churn: bounded growth
    // ------------------------------------------------------------------

    #[test]
    fn version_churn_bounded_growth() {
        // Feed an event, then feed the same event_id with updated data.
        // Store size must stay at 1 event.
        let s = |hh: i8| {
            let t = utc(2026, 6, 10, hh, 0, 0);
            let days = 61785u16; // MJD for 2026-06-10
            let mjd_bytes = days.to_be_bytes();
            let bcd_time = [(hh / 10 * 16 + hh % 10) as u8, 0, 0];
            (
                [
                    mjd_bytes[0],
                    mjd_bytes[1],
                    bcd_time[0],
                    bcd_time[1],
                    bcd_time[2],
                ],
                t,
            )
        };

        let (start1, _) = s(10);
        let (start2, _) = s(14);

        let desc1 = short_event_bytes(b"News at 10", b"");
        let desc2 = short_event_bytes(b"News at 14", b"");

        let eit1 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            100,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                1,
                start1,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc1),
            )],
        ));
        let eit2 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            100,
            crate::tables::SectionVersion::new(1, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                1,
                start2,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc2),
            )],
        ));

        let mut store = EpgStore::new(test_limits());
        store.feed(&eit1).unwrap();
        assert_eq!(store.event_count(), 1);
        store.feed(&eit2).unwrap();
        // Same event_id should overwrite, not duplicate
        assert_eq!(store.event_count(), 1);

        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let evts = store.events(key).unwrap();
        assert_eq!(evts.len(), 1);
        assert_eq!(evts[0].event_name.as_deref(), Some("News at 14"));
    }

    #[test]
    fn retain_services_drops_rejected_services_and_their_collector_state() {
        let start = start_raw(2026, 6, 10, 10);
        let eit = |service_id: u16, name: &[u8]| {
            serialize_eit(&crate::tables::eit::EitSection::new(
                crate::tables::eit::EitKind::PresentFollowingActual,
                0x4Eu8,
                service_id,
                crate::tables::SectionVersion::new(0, true, 0, 0),
                1,
                1,
                0u8,
                0x5Fu8,
                vec![crate::tables::eit::EitEvent::new(
                    1,
                    start,
                    [1, 0, 0],
                    crate::tables::RunningStatus::Undefined,
                    false,
                    crate::descriptors::DescriptorLoop::new(&short_event_bytes(name, b"")),
                )],
            ))
        };
        let key = |service_id: u16| ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id,
        };

        let mut store = EpgStore::new(test_limits());
        store.feed(&eit(100, b"Kept")).unwrap();
        store.feed(&eit(200, b"Dropped")).unwrap();
        assert_eq!(store.service_count(), 2);
        assert_eq!(store.event_count(), 2);

        store.retain_services(|k| k.service_id == 100);

        assert_eq!(store.service_count(), 1);
        assert_eq!(store.event_count(), 1);
        assert!(store.events(key(200)).is_none());
        let kept = store.events(key(100)).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].event_name.as_deref(), Some("Kept"));

        // The collector's version gate for the dropped service was cleared too,
        // so the identical section is accepted again instead of being skipped.
        store.feed(&eit(200, b"Dropped")).unwrap();
        assert_eq!(store.service_count(), 2);
        assert_eq!(store.events(key(200)).unwrap().len(), 1);
    }

    // ------------------------------------------------------------------
    // schedule range query
    // ------------------------------------------------------------------

    #[test]
    fn schedule_range_query() {
        let t0900 = utc(2026, 6, 10, 9, 0, 0);
        let t1000 = utc(2026, 6, 10, 10, 0, 0);
        let t1100 = utc(2026, 6, 10, 11, 0, 0);
        let t1200 = utc(2026, 6, 10, 12, 0, 0);

        let sec = core::time::Duration::from_secs(1800);
        let mut store = EpgStore::new(test_limits());
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let svc = store.cache.entry(key).or_default();
        for (id, t) in [(1, t0900), (2, t1000), (3, t1100)] {
            svc.events.insert(
                id,
                EpgEvent {
                    event_id: id,
                    start_time: Some(t),
                    duration: Some(sec),
                    running_status: RunningStatus::Undefined,
                    free_ca_mode: false,
                    event_name: Some(format!("Event {id}")),
                    event_text: None,
                    extended_text: None,
                    extended_items: vec![],
                    extended_by_language: Vec::new(),
                    content_nibbles: vec![],
                    ratings: vec![],
                    crids: vec![],
                },
            );
        }

        // [10:00, 12:00) → events 2 and 3
        let events = store.schedule(key, t1000, t1200).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_id, 2);
        assert_eq!(events[1].event_id, 3);

        // [12:00, 13:00) → empty
        let events = store.schedule(key, t1200, t1100).unwrap();
        assert!(events.is_empty());
    }

    #[test]
    fn schedule_end_bound_is_exclusive() {
        let t1000 = utc(2026, 6, 10, 10, 0, 0);
        let t1100 = utc(2026, 6, 10, 11, 0, 0);
        let t1200 = utc(2026, 6, 10, 12, 0, 0);
        let sec = core::time::Duration::from_secs(3600);

        let mut store = EpgStore::new(test_limits());
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let svc = store.cache.entry(key).or_default();
        for (id, t) in [(1, t1000), (2, t1100), (3, t1200)] {
            svc.events.insert(id, empty_event(id, Some(t), Some(sec)));
        }

        // [10:00, 12:00) excludes the event starting exactly at 12:00.
        let events = store.schedule(key, t1000, t1200).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_id, 1);
        assert_eq!(events[1].event_id, 2);

        // [11:00, 12:00) includes the event starting exactly at 11:00.
        let events = store.schedule(key, t1100, t1200).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, 2);
    }

    // ------------------------------------------------------------------
    // Cap enforcement: max_services bounds service-count growth
    // ------------------------------------------------------------------

    #[test]
    fn max_services_capped_evicts_least_recently_touched() {
        // Feed 3 distinct services with a cap of 2. Regression for r02-W5:
        // the least-recently-touched service (100) must be evicted to admit
        // the 3rd (300), not silently refused forever.
        let mut store = EpgStore::new(EpgLimits {
            max_services: 2,
            ..test_limits()
        });

        let desc = short_event_bytes(b"Test", b"");
        let key100 = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let key300 = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 300,
        };

        // Service 100
        let sr1 = start_raw(2026, 6, 10, 10);
        let eit1 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            100,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                1,
                sr1,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc),
            )],
        ));
        store.feed(&eit1).unwrap();
        assert_eq!(store.service_count(), 1);

        // Service 200
        let sr2 = start_raw(2026, 6, 10, 11);
        let eit2 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            200,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                3,
                sr2,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc),
            )],
        ));
        store.feed(&eit2).unwrap();
        assert_eq!(store.service_count(), 2);

        // Service 300 — a new key at capacity evicts the least-recently
        // touched service (100), instead of being rejected forever.
        let sr3 = start_raw(2026, 6, 10, 12);
        let eit3 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            300,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                5,
                sr3,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc),
            )],
        ));
        store.feed(&eit3).unwrap();
        assert_eq!(
            store.service_count(),
            2,
            "cap holds at 2 after evicting to admit the 3rd"
        );
        assert!(
            store.events(key100).is_none(),
            "least-recently-touched service (100) must be evicted"
        );
        assert!(
            store.events(key300).is_some(),
            "new service (300) must be admitted"
        );
        assert_eq!(store.services_evicted_for_capacity(), 1);

        // Re-touching service 200 (still present) does not evict it, and
        // clearing still frees all capacity as before.
        store.clear();
        store.feed(&eit1).unwrap();
        assert_eq!(store.service_count(), 1);
        assert!(store.events(key100).is_some());
    }

    /// Regression for issue #1002: before the fix, `EpgStore::new(test_limits())`'s
    /// collector used the `EitCollector` default cap (256 logical keys),
    /// entirely independent of `max_services` (1024) — "the two defaults
    /// contradict each other". A DTH multiplex carrying EIT present/following
    /// for 300 services needs only 300 collector keys (one each): well under
    /// `max_services` (1024), but over the old, independent 256-key
    /// collector default. The collector-level LRU fix (`collect::eit`) alone
    /// would already keep every service's EPG data correct here (an evicted
    /// collector key just re-admits), so the meaningful assertion for
    /// *this* fix is that no eviction happens at all: the derived cap
    /// (`max_services * 17` = 17,408) comfortably covers 300 keys, unlike the
    /// old independent 256-key default.
    #[test]
    fn default_collector_cap_covers_300_synthetic_services_without_eviction() {
        let mut store = EpgStore::new(test_limits()); // default max_services = 1024
        let desc = short_event_bytes(b"E", b"");
        let sr = start_raw(2026, 6, 10, 10);

        for service_id in 0..300u16 {
            let eit = serialize_eit(&crate::tables::eit::EitSection::new(
                crate::tables::eit::EitKind::PresentFollowingActual,
                0x4Eu8,
                service_id,
                crate::tables::SectionVersion::new(0, true, 0, 0),
                1,
                1,
                0u8,
                0x5Fu8,
                vec![crate::tables::eit::EitEvent::new(
                    service_id,
                    sr,
                    [1, 0, 0],
                    crate::tables::RunningStatus::Undefined,
                    false,
                    crate::descriptors::DescriptorLoop::new(&desc),
                )],
            ));
            store.feed(&eit).unwrap();
        }

        assert_eq!(
            store.service_count(),
            300,
            "every one of 300 distinct services must be collected under the default cap"
        );
        assert_eq!(
            store.collector_sections_evicted_for_capacity(),
            0,
            "300 services must fit the derived cap without any eviction churn"
        );
    }

    // ------------------------------------------------------------------
    // Cap enforcement: max_events_per_service bounds per-service events
    // ------------------------------------------------------------------

    #[test]
    fn max_events_per_service_evicts_earliest_event() {
        // Feed 4 distinct event_ids into one service with a cap of 3.
        // Regression for r02-W5: the earliest-starting event (id 10) must be
        // evicted to admit the 4th (id 40), not silently refused forever.
        let mut store = EpgStore::new(EpgLimits {
            max_events_per_service: 3,
            ..test_limits()
        });

        let desc = short_event_bytes(b"Test", b"");
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };

        for (version, (event_id, hour)) in [(10, 10u32), (20, 11), (30, 12), (40, 13)]
            .iter()
            .enumerate()
        {
            let sr = start_raw(2026, 6, 10, *hour);
            let eit = serialize_eit(&crate::tables::eit::EitSection::new(
                crate::tables::eit::EitKind::PresentFollowingActual,
                0x4Eu8,
                100,
                crate::tables::SectionVersion::new(version as u8, true, 0, 0),
                1,
                1,
                0u8,
                0x5Fu8,
                vec![crate::tables::eit::EitEvent::new(
                    *event_id,
                    sr,
                    [1, 0, 0],
                    crate::tables::RunningStatus::Undefined,
                    false,
                    crate::descriptors::DescriptorLoop::new(&desc),
                )],
            ));
            store.feed(&eit).unwrap();
        }

        assert_eq!(
            store.event_count(),
            3,
            "cap holds at 3 after evicting to admit the 4th"
        );
        let ids: Vec<u16> = store
            .events(key)
            .unwrap()
            .iter()
            .map(|e| e.event_id)
            .collect();
        assert!(
            !ids.contains(&10),
            "earliest-starting event (id 10) must be evicted, got {ids:?}"
        );
        assert!(ids.contains(&40), "newest event (id 40) must be admitted");
        assert_eq!(store.events_evicted_for_capacity(), 1);

        // Version churn on a still-present event_id works in place:
        let sr_v2 = start_raw(2026, 6, 10, 20);
        let eit_v2 = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            100,
            crate::tables::SectionVersion::new(1, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                40,
                sr_v2,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc),
            )],
        ));
        store.feed(&eit_v2).unwrap();
        assert_eq!(
            store.event_count(),
            3,
            "version churn on existing event_id must not increase count"
        );
        assert_eq!(
            store.events_evicted_for_capacity(),
            1,
            "updating an existing event_id must not trigger another eviction"
        );

        let evts = store.events(key).unwrap();
        let ev40 = evts.iter().find(|e| e.event_id == 40).unwrap();
        assert_eq!(
            ev40.event_name.as_deref(),
            Some("Test"),
            "existing event updated"
        );
    }

    /// Feed one present/following EIT section carrying `event_id` for
    /// `service_id`.
    fn feed_one_event(
        store: &mut EpgStore,
        service_id: u16,
        event_id: u16,
        version: u8,
        hour: u32,
    ) {
        let desc = short_event_bytes(b"E", b"");
        let sr = start_raw(2026, 6, 10, hour);
        let eit = serialize_eit(&crate::tables::eit::EitSection::new(
            crate::tables::eit::EitKind::PresentFollowingActual,
            0x4Eu8,
            service_id,
            crate::tables::SectionVersion::new(version, true, 0, 0),
            1,
            1,
            0u8,
            0x5Fu8,
            vec![crate::tables::eit::EitEvent::new(
                event_id,
                sr,
                [1, 0, 0],
                crate::tables::RunningStatus::Undefined,
                false,
                crate::descriptors::DescriptorLoop::new(&desc),
            )],
        ));
        store.feed(&eit).unwrap();
    }

    #[test]
    fn collector_logical_key_cap_is_applied() {
        let mut store = EpgStore::new(EpgLimits {
            max_services: 7,
            collector_max_logical_keys: 1,
            ..test_limits()
        });
        for service_id in 1..=8u16 {
            feed_one_event(&mut store, service_id, service_id, 0, 10);
        }
        assert_eq!(
            store.service_count(),
            7,
            "with_max_services must survive with_collector_max_logical_keys"
        );
        assert!(
            store.collector_sections_evicted_for_capacity() >= 1,
            "a collector cap of 1 cannot hold 8 distinct section-set keys"
        );
    }

    #[test]
    fn collector_capacity_evictions_are_reported_exactly() {
        let mut store = EpgStore::new(EpgLimits {
            collector_max_logical_keys: 1,
            ..test_limits()
        });
        feed_one_event(&mut store, 1, 1, 0, 10);
        assert_eq!(store.collector_sections_evicted_for_capacity(), 0);
        feed_one_event(&mut store, 2, 2, 0, 10);
        assert_eq!(
            store.collector_sections_evicted_for_capacity(),
            1,
            "one extra section-set key at a cap of 1 is exactly one eviction"
        );
    }

    #[test]
    fn eviction_counters_start_at_zero_and_count_every_eviction() {
        let fresh = EpgStore::new(test_limits());
        assert_eq!(fresh.services_evicted_for_capacity(), 0);
        assert_eq!(fresh.events_evicted_for_capacity(), 0);

        let mut services = EpgStore::new(EpgLimits {
            max_services: 1,
            ..test_limits()
        });
        for service_id in [100u16, 200, 300] {
            feed_one_event(&mut services, service_id, 1, 0, 10);
        }
        assert_eq!(services.service_count(), 1);
        assert_eq!(
            services.services_evicted_for_capacity(),
            2,
            "three services at a cap of 1 evict twice"
        );
        assert_eq!(services.events_evicted_for_capacity(), 0);

        let mut events = EpgStore::new(EpgLimits {
            max_events_per_service: 1,
            ..test_limits()
        });
        for (version, (event_id, hour)) in [(10u16, 10u32), (20, 11), (30, 12)].iter().enumerate() {
            feed_one_event(&mut events, 100, *event_id, version as u8, *hour);
        }
        assert_eq!(events.event_count(), 1);
        assert_eq!(
            events.events_evicted_for_capacity(),
            2,
            "three event_ids at a cap of 1 evict twice"
        );
        assert_eq!(events.services_evicted_for_capacity(), 0);
    }

    // ------------------------------------------------------------------
    // serde round-trip
    // ------------------------------------------------------------------

    #[cfg(feature = "serde")]
    #[test]
    fn serde_serializes_store_as_json() {
        let t = utc(2026, 6, 10, 20, 0, 0);
        let mut store = EpgStore::new(test_limits());
        let key = ServiceKey {
            original_network_id: 1,
            transport_stream_id: 1,
            service_id: 100,
        };
        let svc = store.cache.entry(key).or_default();
        svc.service_name = Some("BBC One".into());
        svc.events.insert(
            1,
            EpgEvent {
                event_id: 1,
                start_time: Some(t),
                duration: Some(core::time::Duration::from_secs(3600)),
                running_status: RunningStatus::Running,
                free_ca_mode: false,
                event_name: Some("The News".into()),
                event_text: Some("Today's headlines".into()),
                extended_text: None,
                extended_items: vec![],
                extended_by_language: Vec::new(),
                content_nibbles: vec![ContentNibble {
                    level_1: 1,
                    level_2: 1,
                    user: 0,
                }],
                ratings: vec![],
                crids: vec![],
            },
        );

        let json = serde_json::to_string(&store).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let svc_data = &v["1-1-100"];
        assert_eq!(svc_data["service_name"], "BBC One");
        assert_eq!(svc_data["events"][0]["event_name"], "The News");
        assert_eq!(
            svc_data["events"][0]["content_nibbles"][0],
            serde_json::json!({"level_1": 1, "level_2": 1, "user": 0})
        );
    }

    // ------------------------------------------------------------------
    // PresentEventTracker
    // ------------------------------------------------------------------

    /// 40-bit EIT `start_time` for 2026-06-10 at `hour`:00:00 UTC (MJD 61201).
    fn tracker_start_raw(hour: u8) -> [u8; 5] {
        let mjd = 61201u16.to_be_bytes();
        let bcd_hour = (hour / 10) * 16 + (hour % 10);
        [mjd[0], mjd[1], bcd_hour, 0, 0]
    }

    fn eit_event<'a>(
        event_id: u16,
        running: bool,
        descriptors: &'a [u8],
    ) -> crate::tables::eit::EitEvent<'a> {
        crate::tables::eit::EitEvent::new(
            event_id,
            tracker_start_raw(20),
            [0x01, 0x00, 0x00],
            if running {
                RunningStatus::Running
            } else {
                RunningStatus::NotRunning
            },
            false,
            crate::descriptors::DescriptorLoop::new(descriptors),
        )
    }

    fn eit_pf_section<'a>(
        service_id: u16,
        version: u8,
        kind: crate::tables::eit::EitKind,
        events: Vec<crate::tables::eit::EitEvent<'a>>,
    ) -> crate::tables::eit::EitSection<'a> {
        let table_id = match kind {
            crate::tables::eit::EitKind::PresentFollowingOther => {
                crate::tables::eit::TABLE_ID_PF_OTHER
            }
            _ => crate::tables::eit::TABLE_ID_PF_ACTUAL,
        };
        crate::tables::eit::EitSection::new(
            kind,
            table_id,
            service_id,
            crate::tables::SectionVersion::new(version, true, 0, 0),
            6,
            8442,
            0,
            table_id,
            events,
        )
    }

    #[test]
    fn present_tracker_baselines_then_transitions() {
        let first = short_event_bytes(b"First", b"first text");
        let second = short_event_bytes(b"Second", b"second text");
        let kind = crate::tables::eit::EitKind::PresentFollowingActual;
        let mut tracker = PresentEventTracker::new(
            0x0601,
            TEST_QUEUE_CAP,
            core::num::NonZeroUsize::MAX,
            test_resync(),
        );

        let baseline = tracker
            .on_section(&eit_pf_section(
                0x0601,
                1,
                kind,
                vec![eit_event(100, true, &first)],
            ))
            .expect("first section is a baseline");
        match baseline {
            PresentEventChange::Baseline(present) => {
                assert_eq!(present.service_id, 0x0601);
                assert_eq!(present.event.event_id, 100);
                assert_eq!(present.event.event_name.as_deref(), Some("First"));
                assert_eq!(present.event.start_time, Some(utc(2026, 6, 10, 20, 0, 0)));
            }
            other => panic!("expected Baseline, got {other:?}"),
        }

        let transition = tracker
            .on_section(&eit_pf_section(
                0x0601,
                2,
                kind,
                vec![eit_event(101, true, &second)],
            ))
            .expect("a different event_id is a transition");
        match transition {
            PresentEventChange::Transition {
                previous_event_id,
                current,
            } => {
                assert_eq!(previous_event_id, 100);
                assert_eq!(current.service_id, 0x0601);
                assert_eq!(current.event.event_id, 101);
                assert_eq!(current.event.event_name.as_deref(), Some("Second"));
            }
            other => panic!("expected Transition, got {other:?}"),
        }
        assert_eq!(
            tracker
                .current()
                .expect("a present event is tracked")
                .event
                .event_id,
            101
        );
    }

    #[test]
    fn repeated_section_or_same_event_at_a_new_version_yields_nothing() {
        let desc = short_event_bytes(b"Same", b"same text");
        let kind = crate::tables::eit::EitKind::PresentFollowingActual;
        let mut tracker = PresentEventTracker::new(
            1,
            TEST_QUEUE_CAP,
            core::num::NonZeroUsize::MAX,
            test_resync(),
        );

        assert!(
            tracker
                .on_section(&eit_pf_section(
                    1,
                    1,
                    kind,
                    vec![eit_event(100, true, &desc)]
                ))
                .is_some(),
            "the first sighting establishes the baseline"
        );
        assert!(
            tracker
                .on_section(&eit_pf_section(
                    1,
                    1,
                    kind,
                    vec![eit_event(100, true, &desc)]
                ))
                .is_none(),
            "an identical repeated section is not a programme boundary"
        );
        assert!(
            tracker
                .on_section(&eit_pf_section(
                    1,
                    2,
                    kind,
                    vec![eit_event(100, true, &desc)]
                ))
                .is_none(),
            "the same event_id at a new version is not a programme boundary (#3677)"
        );
        assert_eq!(tracker.current().map(|e| e.event.event_id), Some(100));
    }

    #[test]
    fn present_tracker_picks_the_running_event_not_the_first() {
        let following = short_event_bytes(b"Following", b"");
        let present = short_event_bytes(b"Present", b"");
        let change = PresentEventTracker::new(
            1,
            TEST_QUEUE_CAP,
            core::num::NonZeroUsize::MAX,
            test_resync(),
        )
        .on_section(&eit_pf_section(
            1,
            1,
            crate::tables::eit::EitKind::PresentFollowingActual,
            vec![
                eit_event(200, false, &following),
                eit_event(201, true, &present),
            ],
        ))
        .expect("the second event is the running one");
        match change {
            PresentEventChange::Baseline(present) => {
                assert_eq!(present.event.event_id, 201);
                assert_eq!(present.event.event_name.as_deref(), Some("Present"));
            }
            other => panic!("expected Baseline, got {other:?}"),
        }
    }

    #[test]
    fn present_tracker_ignores_other_services_and_other_ts_tables() {
        let desc = short_event_bytes(b"Event", b"");
        let mut tracker = PresentEventTracker::new(
            0x0601,
            TEST_QUEUE_CAP,
            core::num::NonZeroUsize::MAX,
            test_resync(),
        );

        assert!(
            tracker
                .on_section(&eit_pf_section(
                    0x0602,
                    1,
                    crate::tables::eit::EitKind::PresentFollowingActual,
                    vec![eit_event(300, true, &desc)],
                ))
                .is_none(),
            "a different service_id is not tracked"
        );
        assert!(
            tracker
                .on_section(&eit_pf_section(
                    0x0601,
                    1,
                    crate::tables::eit::EitKind::PresentFollowingOther,
                    vec![eit_event(301, true, &desc)],
                ))
                .is_none(),
            "the other-TS present/following table is not tracked"
        );
        assert!(tracker.current().is_none());
    }

    #[cfg(feature = "ts")]
    fn ts_packet_for_section(section: &[u8], continuity_counter: u8) -> Vec<u8> {
        const SYNC_BYTE: u8 = 0x47;
        const PAYLOAD_UNIT_START: u8 = 0x40;
        const EIT_PID_HIGH: u8 = 0x00;
        const EIT_PID_LOW: u8 = 0x12;
        const PAYLOAD_ONLY: u8 = 0x10;
        const POINTER_FIELD: u8 = 0x00;
        const STUFFING: u8 = 0xFF;
        const TS_PACKET_SIZE: usize = 188;

        assert!(5 + section.len() <= TS_PACKET_SIZE);
        let mut packet = vec![STUFFING; TS_PACKET_SIZE];
        packet[0] = SYNC_BYTE;
        packet[1] = PAYLOAD_UNIT_START | EIT_PID_HIGH;
        packet[2] = EIT_PID_LOW;
        packet[3] = PAYLOAD_ONLY | (continuity_counter & 0x0F);
        packet[4] = POINTER_FIELD;
        packet[5..5 + section.len()].copy_from_slice(section);
        packet
    }

    #[cfg(feature = "ts")]
    #[test]
    fn feeding_more_changes_than_the_queue_cap_drops_the_oldest() {
        let desc = short_event_bytes(b"Event", b"");
        let kind = crate::tables::eit::EitKind::PresentFollowingActual;
        let mut tracker = PresentEventTracker::new(
            1,
            TEST_QUEUE_CAP,
            core::num::NonZeroUsize::MAX,
            test_resync(),
        );

        let total = TEST_QUEUE_CAP.get() + 1;
        for i in 0..total {
            let version = u8::try_from(i).expect("version fits");
            let event_id = 100 + u16::try_from(i).expect("event id fits");
            let section = eit_pf_section(1, version, kind, vec![eit_event(event_id, true, &desc)]);
            tracker.feed_ts(&ts_packet_for_section(&serialize_eit(&section), version));
        }

        assert_eq!(tracker.changes_dropped(), 1);
        assert_eq!(
            tracker
                .current()
                .expect("a present event is tracked")
                .event
                .event_id,
            116
        );

        let mut first = None;
        let mut last = None;
        let mut drained = 0;
        for _ in 0..total {
            let Some(change) = tracker.poll_change() else {
                break;
            };
            if first.is_none() {
                first = Some(change.clone());
            }
            last = Some(change);
            drained += 1;
        }
        assert_eq!(drained, TEST_QUEUE_CAP.get());
        match first.expect("queued changes") {
            PresentEventChange::Transition {
                previous_event_id,
                current,
            } => {
                assert_eq!(
                    previous_event_id, 100,
                    "the dropped change was the Baseline for event 100"
                );
                assert_eq!(current.event.event_id, 101);
            }
            other => panic!("expected the oldest surviving Transition, got {other:?}"),
        }
        match last.expect("queued changes") {
            PresentEventChange::Transition {
                previous_event_id,
                current,
            } => {
                assert_eq!(previous_event_id, 115);
                assert_eq!(current.event.event_id, 116);
            }
            other => panic!("expected the newest Transition, got {other:?}"),
        }
        assert_eq!(tracker.poll_change(), None);
    }

    #[test]
    fn profile_presets_are_pinned() {
        assert_eq!(
            crate::collect::EIT_LOGICAL_KEYS_PER_SERVICE,
            EIT_LOGICAL_KEYS_PER_SERVICE
        );
        for profile in broadcast_core::Profile::ALL {
            assert_eq!(
                EpgLimits::for_profile(profile).collector_max_logical_keys,
                crate::collect::EitCollector::for_profile(profile).max_logical_keys(),
                "EPG and collector presets must share one key cap: {profile}"
            );
        }
        let server = EpgLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.max_services, 512);
        assert_eq!(server.max_events_per_service, 4096);
        assert_eq!(server.collector_max_logical_keys, 512 * 17);

        let headend = EpgLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(
            headend,
            EpgLimits {
                max_services: 1024,
                max_events_per_service: 8192,
                collector_max_logical_keys: 1024 * 17,
            }
        );
        let embedded = EpgLimits::for_profile(broadcast_core::Profile::Embedded);
        let device = EpgLimits::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.max_services <= device.max_services);
        assert!(device.max_services <= server.max_services);
        assert!(server.max_services <= headend.max_services);
        assert!(embedded.max_events_per_service <= device.max_events_per_service);
        assert!(device.max_events_per_service <= server.max_events_per_service);
        assert!(server.max_events_per_service <= headend.max_events_per_service);
        assert!(embedded.collector_max_logical_keys <= device.collector_max_logical_keys);
        assert!(device.collector_max_logical_keys <= server.collector_max_logical_keys);
        assert!(server.collector_max_logical_keys <= headend.collector_max_logical_keys);
        assert_eq!(
            headend.with_max_services(1).max_services,
            1,
            "typed setter replaces a field"
        );
    }
}
