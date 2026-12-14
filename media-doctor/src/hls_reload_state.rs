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
//! legal delta look like a rewritten window.
//!
//! Segment findings use [`Location::new(1)`]: a media sequence number is a
//! playlist coordinate, not a packet index, and casting it to `usize` would
//! truncate on 32-bit targets. The media sequence number of the offending
//! segment is named explicitly in the finding message instead.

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
    /// forgotten.
    pub max_tracked_segments: usize,
    /// Most findings one [`HlsReloadState::observe`] call may return.
    pub max_findings_per_reload: usize,
    /// How often the watch caller may re-read the playlist while datagrams
    /// keep arriving. The watch clock decides when; this state never reads a
    /// clock itself.
    pub reload_interval: Duration,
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
            reload_interval: HLS_RELOAD_INTERVAL,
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

    /// Replace [`Self::reload_interval`].
    #[must_use]
    pub const fn with_reload_interval(mut self, interval: Duration) -> Self {
        self.reload_interval = interval;
        self
    }
}

/// Default pacing of the `watch --hls-reload` file re-read: one reload every
/// 10 seconds of ingest clock, not once per datagram.
pub const HLS_RELOAD_INTERVAL: Duration = Duration::from_secs(10);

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
        // Check the bound BEFORE storing a window, and store at most that
        // many segments so our own memory stays bounded too.
        let too_large = playlist.segments.len() > self.limits.max_tracked_segments;
        let current = self.snapshot_of(playlist, skipped);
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
        let mut segments = BTreeMap::new();
        let cap = self.limits.max_tracked_segments;
        for (index, segment) in playlist.segments.iter().enumerate().take(cap) {
            let number = playlist
                .msn
                .value()
                .saturating_add(skipped)
                .saturating_add(index as u64);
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
    // [6.2.2-M2]: on a sliding window, MSN rises by exactly the number of
    // segments removed from the start. Checked even without overlap: a
    // missed reload removing a whole window must not look clean.
    let removed_from_start = prev
        .segments
        .keys()
        .filter(|number| **number < current.msn)
        .count() as u64;
    if !msn_decreased && current.msn.saturating_sub(prev.msn) != removed_from_start {
        out.push(
            Severity::Error,
            "hls-reload-msn-removal-count",
            "EXT-X-MEDIA-SEQUENCE did not rise by the number of segments removed from the start — §6.2.2 [6.2.2-M2]",
        );
    }
    // A DSN rise is only comparable when the two windows overlap. With no
    // overlap (missed reload, jump, delta update) the removed discontinuity
    // tags are unknown, so only monotonicity can be judged. An MSN decrease
    // has its own finding; do not add a DSN side effect.
    let overlaps = prev
        .segments
        .keys()
        .any(|number| current.segments.contains_key(number));
    // EXT-X-SKIP removes the first `skipped` segments of the previous
    // window without moving EXT-X-MEDIA-SEQUENCE; those removals are legal.
    let skipped_end = current.msn.saturating_add(skipped);
    let removed_discontinuities = prev
        .segments
        .iter()
        .filter(|(number, identity)| **number < skipped_end && identity.discontinuous)
        .count() as u64;
    let dsn_rise = current.dsn.saturating_sub(prev.dsn);
    if current.dsn < prev.dsn
        || (!msn_decreased && overlaps && dsn_rise > 0 && dsn_rise != removed_discontinuities)
    {
        out.push(
            Severity::Error,
            "hls-reload-discontinuity-sequence",
            "EXT-X-DISCONTINUITY-SEQUENCE decreased, or rose without a matching discontinuity-tagged segment leaving an overlapping window — §6.2.2 [6.2.2-M10], [6.2.2-M11]",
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
                "A playlist changed after EXT-X-ENDLIST was declared — §6.2.2 [6.2.2-M12]",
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
        let appended_only = current.msn >= prev.msn
            && current.dsn >= prev.dsn
            && current.segments.len() >= prev.segments.len()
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
    let first_live = prev.segments.keys().next().copied().unwrap_or(0);
    let skipped_end = skipped_end.max(first_live);
    for (number, old) in &prev.segments {
        if *number < current.msn || *number < skipped_end {
            continue; // slid out, or omitted by a legal delta update
        }
        match current.segments.get(number) {
            Some(new) if old != new => out.push_segment(
                "hls-reload-segment-immutable",
                *number,
                "A Media Segment kept its Media Sequence Number but changed its URI, duration or discontinuity flag — §6.2.1 [6.2.1-M10]",
            ),
            None if *number > first_live => out.push_segment(
                "hls-reload-removal-order",
                *number,
                "A Media Segment was removed other than from the start of the playlist — §6.2.1 [6.2.1-M10], §6.2.2 [6.2.2-M5]",
            ),
            None | Some(_) => {} // removed from the start, legal
        }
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
