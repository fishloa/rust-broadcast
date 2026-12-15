//! Cross-reload Media Playlist rules (RFC 8216bis §6.2.1, §6.2.2).
//!
//! [`HlsReloadState`] is sans-IO: a caller fetches one Media Playlist per
//! reload and offers the parsed document through [`HlsReloadState::observe`].
//! It keeps only the segment identities needed to detect changes and reports
//! one finding per broken rule; nothing here reads a clock or performs I/O.
//!
//! A Playlist Delta Update (`EXT-X-SKIP`, §4.4.5.2) names only the segments
//! that survived the skip. Those segments start at the media sequence number
//! following the skipped ones (`msn + SKIPPED-SEGMENTS`), not at
//! `EXT-X-MEDIA-SEQUENCE` itself; treating the two as equal would make every
//! legal delta look like a rewritten window. The observer therefore keeps a
//! FULL LOGICAL WINDOW: the listed segments plus the skipped prefix carried
//! from the last full knowledge as present-but-unchanged. Removal counts and
//! comparisons use that logical window, not just the segments on the wire.
//!
//! A window that exceeds [`HlsReloadLimits::max_tracked_segments`] produces a
//! typed `hls-reload-limit` finding; even `max_tracked_segments == 0` emits it.
//! The bound applies to the FULL LOGICAL WINDOW — carried skipped entries plus
//! listed segments — not just the segments on the wire. Only tracked segments
//! are carried forward, so a capped observer never invents findings about
//! segments beyond the cap on later reloads.
//!
//! Segment findings use [`Location::new(1)`]: a media sequence number is a
//! playlist coordinate, not a packet index, and casting it to `usize` would
//! truncate on 32-bit targets. The media sequence number of the offending
//! segment is named in [`StreamLocator::HlsMediaSequence`] instead.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use crate::report::{Finding, Location, Severity};
use broadcast_hls::{MediaPlaylist, PlaylistType};

/// Caller-owned bounds for one live playlist's reload observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HlsReloadLimits {
    /// Most Media Segments whose identity this observer keeps across
    /// reloads. A playlist past this bound is reported, never silently
    /// forgotten; zero is accepted and always reports the bound.
    pub max_tracked_segments: usize,
    /// Most findings one [`HlsReloadState::observe`] call may return.
    pub max_findings_per_reload: usize,
    /// Pacing of playlist re-reads while datagrams keep arriving. A profile
    /// preset does **not** choose a value: `None` means reloading is disabled
    /// until a caller supplies an interval with
    /// [`Self::with_reload_interval`]. `Duration::ZERO` means DISABLED: the
    /// limit stores `None`, so reloading never becomes due. A zero interval
    /// is never implied, so no caller can accidentally reload on every
    /// datagram.
    pub reload_interval: Option<Duration>,
}

impl HlsReloadLimits {
    /// Named preset for `profile`. Every value is a documented constant.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_tracked_segments: profile.select(
                TRACKED_SEGMENTS_EMBEDDED,
                TRACKED_SEGMENTS_DEVICE,
                TRACKED_SEGMENTS_SERVER,
                TRACKED_SEGMENTS_HEADEND,
            ),
            max_findings_per_reload: profile.select(
                FINDINGS_PER_RELOAD_EMBEDDED,
                FINDINGS_PER_RELOAD_DEVICE,
                FINDINGS_PER_RELOAD_SERVER,
                FINDINGS_PER_RELOAD_HEADEND,
            ),
            // No library-chosen interval: `None` means never reload until the
            // caller opts in with a positive Duration.
            reload_interval: None,
        }
    }

    /// Replace [`Self::max_tracked_segments`].
    #[must_use]
    pub const fn with_max_tracked_segments(mut self, max: usize) -> Self {
        self.max_tracked_segments = max;
        self
    }

    /// Replace [`Self::max_findings_per_reload`].
    #[must_use]
    pub const fn with_max_findings_per_reload(mut self, max: usize) -> Self {
        self.max_findings_per_reload = max;
        self
    }

    /// Set the interval at which the caller may re-read the playlist.
    ///
    /// Pacing belongs to the caller: the watch library only enforces the
    /// value it is given and never prescribes a number of its own. Passing
    /// `Duration::ZERO` DISABLES reloads: it is stored as `None`, matching
    /// `hls_reload_due` returning false for a disabled interval, so a live
    /// feed never reloads on every datagram. The profile preset has no
    /// interval at all, which also disables reloading.
    #[must_use]
    pub const fn with_reload_interval(mut self, interval: Duration) -> Self {
        self.reload_interval = if interval.is_zero() {
            None
        } else {
            Some(interval)
        };
        self
    }
}

const TRACKED_SEGMENTS_EMBEDDED: usize = 65_536;
const TRACKED_SEGMENTS_DEVICE: usize = 262_144;
const TRACKED_SEGMENTS_SERVER: usize = 1_048_576;
const TRACKED_SEGMENTS_HEADEND: usize = 4_194_304;
const FINDINGS_PER_RELOAD_EMBEDDED: usize = 16;
const FINDINGS_PER_RELOAD_DEVICE: usize = 32;
const FINDINGS_PER_RELOAD_SERVER: usize = 64;
const FINDINGS_PER_RELOAD_HEADEND: usize = 128;

#[derive(Debug, Clone, PartialEq)]
struct SegmentIdentity {
    uri: String,
    duration: f64,
    discontinuous: bool,
}

/// Observation of successive reloads of ONE Media Playlist.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HlsReloadState {
    limits: HlsReloadLimits,
    previous: Option<Previous>,
    reloads: u64,
    findings_total: u64,
}
#[derive(Debug, Clone)]
struct Previous {
    msn: u64,
    dsn: u64,
    target_duration: u32,
    endlist: bool,
    playlist_type: Option<PlaylistType>,
    /// True when the full logical window (carried skipped entries plus
    /// listed segments) exceeded the tracking cap on this reload.
    capped: bool,
    /// Full logical window: every segment represented by the playlist,
    /// including skipped-but-present delta entries carried from the last
    /// full knowledge. Only segments inside the tracking cap are stored.
    segments: BTreeMap<u64, SegmentIdentity>,
}

impl HlsReloadState {
    /// Create an observer for one playlist, bounded by `limits`.
    #[must_use]
    pub const fn new(limits: HlsReloadLimits) -> Self {
        Self {
            limits,
            previous: None,
            reloads: 0,
            findings_total: 0,
        }
    }

    /// Offer one successive reload. The first reload establishes the
    /// baseline and produces no findings.
    #[must_use]
    pub fn observe(&mut self, playlist: &MediaPlaylist) -> Vec<Finding> {
        self.reloads += 1;
        let skipped = playlist.skip.as_ref().map_or(0, |s| s.skipped_segments);
        let current = self.snapshot_of(playlist, skipped);
        let too_large = current.capped;
        let mut collector = Collector::new(self.limits.max_findings_per_reload);
        if let Some(previous) = &self.previous {
            compare(previous, &current, skipped, &mut collector);
        }
        if too_large {
            collector.push(
                Severity::Error,
                "hls-reload-limit",
                "A playlist exceeded the caller's reload tracking bound",
            );
        }
        let out = collector.finish();
        self.findings_total += out.len() as u64;
        self.previous = Some(current);
        out
    }

    /// Number of reloads offered.
    #[must_use]
    pub const fn reloads(&self) -> u64 {
        self.reloads
    }

    /// Number of cross-reload findings emitted.
    #[must_use]
    pub const fn findings_total(&self) -> u64 {
        self.findings_total
    }

    fn snapshot_of(&self, playlist: &MediaPlaylist, skipped: u64) -> Previous {
        let cap = self.limits.max_tracked_segments;
        let first_listed = playlist.msn.value().saturating_add(skipped);
        // The logical window is the skipped prefix (present-but-unchanged)
        // plus the listed segments. These ranges are disjoint by MSN, so
        // their sizes add; counting only listed segments would silently drop
        // a cap violation when carry pushes the window over the bound.
        let logical_window = skipped.saturating_add(playlist.segments.len() as u64) > cap as u64;
        let mut segments = BTreeMap::new();
        if skipped > 0
            && let Some(previous) = &self.previous
        {
            for (number, identity) in &previous.segments {
                if *number >= playlist.msn.value() && *number < first_listed && segments.len() < cap
                {
                    segments.insert(*number, identity.clone());
                }
            }
        }
        for (index, segment) in playlist.segments.iter().enumerate() {
            let number = first_listed.saturating_add(index as u64);
            if segments.len() >= cap {
                break;
            }
            segments.insert(
                number,
                SegmentIdentity {
                    uri: segment.uri.clone(),
                    duration: segment.duration.get(),
                    discontinuous: segment.discontinuous,
                },
            );
        }
        Previous {
            msn: playlist.msn.value(),
            dsn: playlist.discontinuity_sequence,
            target_duration: playlist.target_duration,
            endlist: playlist.endlist,
            playlist_type: playlist.playlist_type,
            capped: logical_window,
            segments,
        }
    }
}

fn compare(prev: &Previous, current: &Previous, skipped: u64, out: &mut Collector) {
    let msn_decreased = current.msn < prev.msn;
    if msn_decreased {
        out.push(
            Severity::Error,
            "hls-reload-media-sequence",
            "EXT-X-MEDIA-SEQUENCE decreased — §6.2.2 [6.2.2-M3]",
        );
    }
    // Overlap is judged on logical windows: a delta's skipped prefix is
    // still present, so it overlaps the previous window. With no overlap
    // (missed reload, e.g. prev 100..110 and current MSN 120) the removed
    // segments are unknown: [6.2.2-M2] can only judge that MSN did not
    // decrease, and no removal-count finding is emitted.
    let current_end = current
        .segments
        .keys()
        .next_back()
        .map_or(current.msn, |n| n.saturating_add(1));
    let current_start = current
        .segments
        .keys()
        .next()
        .copied()
        .unwrap_or(current.msn);
    let prev_end = prev
        .segments
        .keys()
        .next_back()
        .map_or(prev.msn, |n| n.saturating_add(1));
    let prev_start = prev.segments.keys().next().copied().unwrap_or(prev.msn);
    let overlaps = prev_start < current_end && current_start < prev_end;
    // [6.2.2-M2]: on a sliding window, MSN rises by exactly the number of
    // segments removed from the start. Skipped-but-present delta segments
    // are in the logical window and are not removals.
    let removed_from_start = prev
        .segments
        .keys()
        .filter(|number| **number < current.msn)
        .count() as u64;
    if overlaps && !msn_decreased && current.msn.saturating_sub(prev.msn) != removed_from_start {
        out.push(
            Severity::Error,
            "hls-reload-msn-removal-count",
            "EXT-X-MEDIA-SEQUENCE did not rise by the number of segments removed from the start — §6.2.2 [6.2.2-M2]",
        );
    }
    // [6.2.2-M10]: every discontinuity-tagged segment removed from the
    // start must raise DSN. A delta's skipped segments are still present in
    // the logical window, so they are not counted as removed. The old
    // `dsn_rise > 0` guard hid a removed tagged segment with unchanged DSN.
    // With no overlap only monotonicity can be judged; an MSN decrease has
    // its own finding and gets no DSN side effect.
    let removed_discontinuities = prev
        .segments
        .iter()
        .filter(|(number, identity)| **number < current.msn && identity.discontinuous)
        .count() as u64;
    let dsn_rise = current.dsn.saturating_sub(prev.dsn);
    if current.dsn < prev.dsn
        || (overlaps
            && !msn_decreased
            && (dsn_rise > 0 || removed_discontinuities > 0)
            && dsn_rise != removed_discontinuities)
    {
        out.push(
            Severity::Error,
            "hls-reload-discontinuity-sequence",
            "EXT-X-DISCONTINUITY-SEQUENCE decreased, or did not rise by the number of discontinuity-tagged segments removed from the start — §6.2.2 [6.2.2-M10], [6.2.2-M11]",
        );
    }
    if current.target_duration != prev.target_duration {
        out.push(
            Severity::Error,
            "hls-reload-target-duration",
            "EXT-X-TARGETDURATION changed between reloads — §6.2.1 [6.2.1-M13]",
        );
    }
    // [6.2.1-M10]/[6.2.1-M11]/[6.2.2-M12]: after ENDLIST the playlist is
    // immutable, whatever its declared type. Checked independently of the
    // EVENT/VOD rules, not behind an early return.
    if prev.endlist {
        if !current.endlist {
            out.push(
                Severity::Error,
                "hls-reload-endlist-stable",
                "EXT-X-ENDLIST was removed after it had been declared — §6.2.1 [6.2.1-M10]",
            );
        } else if !same_document(prev, current) {
            out.push(
                Severity::Error,
                "hls-reload-after-endlist-immutable",
                "A playlist changed after EXT-X-ENDLIST was declared — §6.2.1 [6.2.1-M10]",
            );
        }
    }
    // Playlist type is a declaration of the playlist's whole life:
    // [6.2.1-M11] VOD never changes, [6.2.1-M12] EVENT only appends,
    // [6.2.2-M12] an EVENT playlist must not become absent. A type may
    // neither appear nor disappear between reloads.
    if prev.playlist_type != current.playlist_type {
        out.push(
            Severity::Error,
            "hls-reload-playlist-type",
            "EXT-X-PLAYLIST-TYPE appeared, disappeared or changed between reloads — §6.2.1 [6.2.1-M11], [6.2.1-M12], §6.2.2 [6.2.2-M12]",
        );
    }
    if prev.playlist_type == Some(PlaylistType::Event) {
        let appended_only = current.msn == prev.msn
            && current.dsn >= prev.dsn
            && prev
                .segments
                .iter()
                .all(|(number, old)| current.segments.get(number).is_none_or(|new| old == new));
        if !appended_only {
            out.push(
                Severity::Error,
                "hls-reload-event-append-only",
                "EVENT playlist removed or changed a segment — §6.2.1 [6.2.1-M12]",
            );
        }
    }
    if prev.playlist_type == Some(PlaylistType::Vod) && !same_document(prev, current) {
        out.push(
            Severity::Error,
            "hls-reload-vod-immutable",
            "VOD playlist changed between reloads — §6.2.1 [6.2.1-M11]",
        );
    }
    // A delta update's skipped entries are present-but-unchanged in the
    // logical window; only listed segments can change identity here. Capped
    // windows are compared only where both sides tracked the segment.
    let skipped_end = current.msn.saturating_add(skipped);
    for (number, old) in &prev.segments {
        if *number < current.msn {
            continue; // slid out of the logical window
        }
        if *number >= skipped_end && !current.segments.contains_key(number) {
            // A listed segment can only be missing if it is beyond the
            // current cap (never tracked) or removed out of order.
            if current.capped && *number >= current_end {
                continue; // beyond the current cap: never tracked
            }
            if *number >= current.msn {
                out.push_segment(
                    "hls-reload-removal-order",
                    *number,
                    "A Media Segment was removed other than from the start of the playlist — §6.2.1 [6.2.1-M10], §6.2.2 [6.2.2-M5]",
                );
            }
            continue;
        }
        if let Some(new) = current.segments.get(number)
            && old != new
        {
            out.push_segment(
                "hls-reload-segment-immutable",
                *number,
                "A Media Segment kept its Media Sequence Number but changed its URI, duration or discontinuity flag — §6.2.1 [6.2.1-M10]",
            );
        }
        // Skipped-but-present entries have no carrier on the wire, so no
        // further check is possible or needed for them.
    }
}

fn same_document(prev: &Previous, current: &Previous) -> bool {
    prev.msn == current.msn
        && prev.dsn == current.dsn
        && prev.endlist == current.endlist
        && prev.playlist_type == current.playlist_type
        && prev.target_duration == current.target_duration
        && prev.segments == current.segments
}

/// Findings from one reload, capped with the last slot reserved for a typed
/// truncation finding. `hls-reload-limit` is emitted last and is never the
/// finding the truncation slot displaces.
struct Collector {
    cap: usize,
    findings: Vec<Finding>,
    dropped: u64,
}

impl Collector {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            findings: Vec::new(),
            dropped: 0,
        }
    }

    fn push(&mut self, severity: Severity, rule: &str, message: &str) {
        self.push_at(severity, rule, message);
    }

    /// Segment findings name the media sequence number in their location,
    /// never as a truncated packet/line index.
    fn push_segment(&mut self, rule: &str, msn: u64, message: &str) {
        self.push_with_location(
            Severity::Error,
            rule,
            Location::at_hls_media_sequence(1, msn),
            message,
        );
    }

    fn push_at(&mut self, severity: Severity, rule: &str, message: &str) {
        self.push_with_location(severity, rule, Location::new(1), message);
    }

    fn push_with_location(
        &mut self,
        severity: Severity,
        rule: &str,
        location: Location,
        message: &str,
    ) {
        if self.cap == 0 {
            // A zero cap is not silence: every finding is dropped and
            // `finish` emits one typed truncation finding.
            self.dropped += 1;
            return;
        }
        if self.findings.len() + 1 >= self.cap && !self.findings.is_empty() {
            // Reserve the last slot for truncation; never drop the limit
            // finding, which is always pushed after the others.
            if let Some(victim) = self
                .findings
                .iter()
                .rposition(|f| f.rule_id != "hls-reload-limit")
            {
                self.findings.remove(victim);
            } else if rule != "hls-reload-limit" {
                // Only limit findings remain: the incoming finding is the
                // one dropped, never the limit finding already kept.
                self.dropped += 1;
                return;
            }
            self.dropped += 1;
        }
        self.findings
            .push(Finding::new(severity, location, rule, message.to_string()));
    }

    fn finish(mut self) -> Vec<Finding> {
        if self.dropped > 0 {
            if self.cap == 0 {
                // A zero cap has no real findings to displace; emit the
                // typed truncation finding alone, as documented on the cap.
                let mut out = Vec::new();
                out.push(Finding::new(
                    Severity::Error,
                    Location::new(1),
                    "hls-reload-truncated",
                    alloc::format!(
                        "{} findings were dropped by the caller's per-reload cap",
                        self.dropped
                    ),
                ));
                return out;
            }
            if self.findings.len() >= self.cap {
                // At cap=1 only a limit finding can remain. Keeping it is
                // more useful than a truncation notice (whose subject would
                // then be the limit finding itself).
                let Some(victim) = self
                    .findings
                    .iter()
                    .rposition(|f| f.rule_id != "hls-reload-limit")
                else {
                    return self.findings;
                };
                self.findings.remove(victim);
                self.dropped += 1;
            }
            self.findings.push(Finding::new(
                Severity::Error,
                Location::new(1),
                "hls-reload-truncated",
                alloc::format!(
                    "{} findings were dropped by the caller's per-reload cap",
                    self.dropped
                ),
            ));
        }
        self.findings
    }
}
