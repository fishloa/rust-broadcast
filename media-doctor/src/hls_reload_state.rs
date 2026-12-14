//! Cross-reload Media Playlist rules (RFC 8216bis §6.2.1, §6.2.2).
//!
//! [`HlsReloadState`] is sans-IO: a caller fetches one Media Playlist per
//! reload and offers the parsed document through [`HlsReloadState::observe`].
//! It keeps only the segment identities needed to detect changes and reports
//! one finding per broken rule; nothing here reads a clock or performs I/O.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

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
        let mut out = Vec::new();
        self.reloads += 1;
        let current = self.snapshot_of(playlist);
        if let Some(previous) = &self.previous {
            self.compare(previous, &current, &mut out);
        }
        out.truncate(self.limits.max_findings_per_reload);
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

    fn snapshot_of(&self, playlist: &MediaPlaylist) -> Previous {
        let mut segments = BTreeMap::new();
        for (index, segment) in playlist.segments.iter().enumerate() {
            let number = playlist.msn.value().saturating_add(index as u64);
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
    fn compare(&self, prev: &Previous, current: &Previous, out: &mut Vec<Finding>) {
        if current.msn < prev.msn {
            self.push(
                out,
                Severity::Error,
                "hls-reload-media-sequence",
                1,
                "EXT-X-MEDIA-SEQUENCE decreased — §6.2.2 [6.2.2-M3]",
            );
        }
        let removed_discontinuities = prev
            .segments
            .iter()
            .filter(|(number, identity)| **number < current.msn && identity.discontinuous)
            .count() as u64;
        if current.dsn < prev.dsn || current.dsn.saturating_sub(prev.dsn) != removed_discontinuities
        {
            self.push(out, Severity::Error, "hls-reload-discontinuity-sequence", 1,
                "EXT-X-DISCONTINUITY-SEQUENCE changed without a matching discontinuity-tagged segment leaving the window — §6.2.2 [6.2.2-M10], [6.2.2-M11]");
        }
        if current.target_duration != prev.target_duration {
            self.push(
                out,
                Severity::Error,
                "hls-reload-target-duration",
                1,
                "EXT-X-TARGETDURATION changed between reloads — §6.2.1 [6.2.1-M13]",
            );
        }
        if prev.endlist && !current.endlist {
            self.push(
                out,
                Severity::Error,
                "hls-reload-endlist-stable",
                1,
                "EXT-X-ENDLIST was removed after it had been declared — §6.2.1 [6.2.1-M10]",
            );
        }
        if prev.endlist != current.endlist && prev.endlist {
            return;
        }
        if prev.playlist_type == Some(PlaylistType::Event)
            && (current.msn > prev.msn
                || current.dsn > prev.dsn
                || prev
                    .segments
                    .keys()
                    .any(|number| !current.segments.contains_key(number)))
        {
            self.push(
                out,
                Severity::Error,
                "hls-reload-event-append-only",
                1,
                "EVENT playlist removed or changed a segment — §6.2.1 [6.2.1-M12]",
            );
        }
        if prev.playlist_type == Some(PlaylistType::Vod) && !same_document(prev, current) {
            self.push(
                out,
                Severity::Error,
                "hls-reload-vod-immutable",
                1,
                "VOD playlist changed between reloads — §6.2.1 [6.2.1-M11]",
            );
        }
        for number in prev
            .segments
            .keys()
            .filter(|number| **number >= current.msn)
        {
            let Some(old) = prev.segments.get(number) else {
                continue;
            };
            if let Some(new) = current.segments.get(number) {
                if old != new {
                    self.push(out, Severity::Error, "hls-reload-segment-immutable", *number as usize,
                        "A Media Segment kept its Media Sequence Number but changed its URI, duration or discontinuity flag — §6.2.1 [6.2.1-M10]");
                }
            } else {
                self.push(out, Severity::Error, "hls-reload-removal-order", *number as usize,
                    "A Media Segment was removed other than from the start of the playlist — §6.2.1 [6.2.1-M10], §6.2.2 [6.2.2-M5]");
            }
        }
        if current.segments.len() > self.limits.max_tracked_segments
            || prev.segments.len() > self.limits.max_tracked_segments
        {
            self.push(
                out,
                Severity::Error,
                "hls-reload-limit",
                1,
                "A playlist exceeded the caller's reload tracking bound",
            );
        }
    }

    fn push(
        &self,
        out: &mut Vec<Finding>,
        severity: Severity,
        rule: &str,
        line: usize,
        message: &str,
    ) {
        if out.len() < self.limits.max_findings_per_reload {
            out.push(Finding::new(
                severity,
                Location::new(line),
                rule,
                message.to_string(),
            ));
        }
    }
}

fn same_document(prev: &Previous, current: &Previous) -> bool {
    prev.msn == current.msn
        && prev.dsn == current.dsn
        && prev.endlist == current.endlist
        && prev.segments == current.segments
}
