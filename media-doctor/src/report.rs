//! Report model: [`Severity`], [`Finding`], and [`Report`].

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use core::fmt;
use mpeg_ts::pid::Pid;

/// Severity of a diagnostic finding.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Severity {
    /// Informational — not necessarily a problem.
    Info,
    /// Something likely wrong but not necessarily stream-breaking.
    Warning,
    /// A definite error (e.g. lost sync byte, invalid CRC).
    Error,
}

impl Severity {
    /// Human-readable label for this severity level.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

broadcast_core::impl_spec_display!(Severity);

/// The stream a [`Location`] names: a transport-stream PID, a container-level
/// media track, or nothing at all.
///
/// A [`Pid`] (13 bits) and a [`TrackId`] (ISO/IEC 14496-12:2026 `track_ID`,
/// 32 bits) are different quantities, so neither widens into the other.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamLocator {
    /// A transport-stream PID.
    Ts(Pid),
    /// A container-level media track (ISO/IEC 14496-12:2026 `track_ID`).
    Track(TrackId),
    /// An HLS Media Sequence Number (RFC 8216bis §4.3.3.2): a segment in a
    /// Media Playlist, not a transport-stream PID or a container track.
    HlsMediaSequence(u64),
    /// No stream applies (a playlist line, an MPD element, a container-level
    /// check with no track).
    Unknown,
}

impl fmt::Display for StreamLocator {
    /// The bare number a report prints, `0` for [`StreamLocator::Unknown`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ts(pid) => write!(f, "{}", pid.value()),
            Self::Track(id) => write!(f, "{}", id.value()),
            Self::HlsMediaSequence(msn) => write!(f, "msn:{msn}"),
            Self::Unknown => f.write_str("0"),
        }
    }
}

impl fmt::UpperHex for StreamLocator {
    /// The `pid=0x{:04X}` field a report prints.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ts(pid) => fmt::UpperHex::fmt(pid, f),
            Self::Track(id) => fmt::UpperHex::fmt(&id.value(), f),
            Self::HlsMediaSequence(msn) => fmt::UpperHex::fmt(msn, f),
            Self::Unknown => fmt::UpperHex::fmt(&0u16, f),
        }
    }
}

#[cfg(feature = "serde")]
const HLS_MSN_PREFIX: &str = "msn:";

#[cfg(feature = "serde")]
impl serde::Serialize for StreamLocator {
    /// The bare number a report prints, so every JSON document that carried
    /// the old `pid` integer is byte-identical. An HLS media sequence number
    /// is a typed string, since it has no PID/track-number representation.
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if let Self::HlsMediaSequence(msn) = self {
            return s.serialize_str(&alloc::format!("{HLS_MSN_PREFIX}{msn}"));
        }
        let raw = match self {
            Self::Ts(pid) => u32::from(pid.value()),
            Self::Track(id) => id.value(),
            Self::Unknown => 0,
            Self::HlsMediaSequence(_) => unreachable!(),
        };
        s.serialize_u32(raw)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for StreamLocator {
    /// A number in the PID range is a [`StreamLocator::Ts`], anything above
    /// it a [`StreamLocator::Track`], and the old unknown `0`…
    ///
    /// …is the one number that cannot round-trip both ways: PID 0 is the
    /// Program Association Table on real transport streams, so a bare `0`
    /// reads back as [`StreamLocator::Unknown`], not a stream on PID 0.
    /// An `msn:<number>` string reads back as an HLS media sequence number.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LocatorVisitor;
        impl<'de> serde::de::Visitor<'de> for LocatorVisitor {
            type Value = StreamLocator;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a PID/track number or an msn:<number> string")
            }
            fn visit_u64<E: serde::de::Error>(self, raw: u64) -> Result<Self::Value, E> {
                let raw = u32::try_from(raw).map_err(E::custom)?;
                Ok(from_raw_locator(raw))
            }
            fn visit_i64<E: serde::de::Error>(self, raw: i64) -> Result<Self::Value, E> {
                let raw = u32::try_from(raw).map_err(E::custom)?;
                Ok(from_raw_locator(raw))
            }
            fn visit_str<E: serde::de::Error>(self, raw: &str) -> Result<Self::Value, E> {
                let Some(text) = raw.strip_prefix(HLS_MSN_PREFIX) else {
                    return Err(E::custom("a locator string must start with msn:"));
                };
                text.parse::<u64>()
                    .map(StreamLocator::HlsMediaSequence)
                    .map_err(E::custom)
            }
        }
        d.deserialize_any(LocatorVisitor)
    }
}

#[cfg(feature = "serde")]
fn from_raw_locator(raw: u32) -> StreamLocator {
    if raw == 0 {
        return StreamLocator::Unknown;
    }
    u16::try_from(raw)
        .ok()
        .and_then(|raw_pid| Pid::try_new(raw_pid).ok())
        .map_or_else(
            || StreamLocator::Track(TrackId::new(raw)),
            StreamLocator::Ts,
        )
}

/// Packet / byte-stream location for a diagnostic finding.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Location {
    /// 0-based TS packet index within the stream.
    pub packet: usize,
    /// The stream the issue was detected on.
    #[cfg_attr(feature = "serde", serde(rename = "pid"))]
    pub stream: StreamLocator,
}

impl Location {
    /// A location with no stream: a playlist line, an MPD element, or a
    /// container-level check with no track.
    #[must_use]
    pub fn new(packet: usize) -> Self {
        Self {
            packet,
            stream: StreamLocator::Unknown,
        }
    }

    /// A location on a transport-stream PID.
    #[must_use]
    pub fn at_pid(packet: usize, pid: Pid) -> Self {
        Self {
            packet,
            stream: StreamLocator::Ts(pid),
        }
    }

    /// A location on a container-level media track (ISO/IEC 14496-12:2026 `track_ID`).
    #[must_use]
    pub fn at_track(packet: usize, track_id: TrackId) -> Self {
        Self {
            packet,
            stream: StreamLocator::Track(track_id),
        }
    }

    /// A location on a Media Playlist segment, named by its media sequence
    /// number (RFC 8216bis §4.3.3.2).
    #[must_use]
    pub fn at_hls_media_sequence(line: usize, msn: u64) -> Self {
        Self {
            packet: line,
            stream: StreamLocator::HlsMediaSequence(msn),
        }
    }
}

/// A single diagnostic finding produced by a [`Diagnostic`](crate::Diagnostic) check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Finding {
    /// Severity level.
    pub severity: Severity,
    /// Stream location.
    pub location: Location,
    /// Machine-readable rule identifier (e.g. `"sync-byte"`).
    pub rule_id: String,
    /// Human-readable explanation.
    pub message: String,
}

impl Finding {
    /// Create a new finding.
    pub fn new(
        severity: Severity,
        location: Location,
        rule_id: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            location,
            rule_id: rule_id.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] [{}] packet={} pid=0x{:04X} {}",
            self.severity, self.rule_id, self.location.packet, self.location.stream, self.message
        )
    }
}

/// The repeats of one rule that a capped [`Report`] counted instead of keeping.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Suppressed {
    /// The rule whose findings were counted.
    pub rule_id: String,
    /// Severity of the first suppressed finding.
    pub severity: Severity,
    /// Location of the first suppressed finding.
    pub first: Location,
    /// Location of the last suppressed finding.
    pub last: Location,
    /// How many findings of this rule were counted instead of kept.
    pub count: u64,
}

/// A collection of [`Finding`]s produced by one or more diagnostics.
///
/// A report keeps at most the cap its [`Report::with_cap`] was given;
/// every later finding is folded into one [`Suppressed`] entry per rule (first
/// location, last location, count), so memory is bounded by the cap plus the
/// number of distinct rules. There is no unbounded constructor: the bound is
/// the caller's to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Report {
    findings: Vec<Finding>,
    cap: usize,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Vec::is_empty")
    )]
    suppressed: Vec<Suppressed>,
}

impl Report {
    /// Create an empty report that keeps at most `cap` findings and counts the
    /// rest per rule.
    pub const fn with_cap(cap: usize) -> Self {
        Self {
            findings: Vec::new(),
            cap,
            suppressed: Vec::new(),
        }
    }

    /// The finding cap.
    pub const fn cap(&self) -> usize {
        self.cap
    }

    /// Append a finding, or count it when the cap is reached.
    pub fn push(&mut self, finding: Finding) {
        if self.findings.len() >= self.cap {
            self.suppress(finding);
        } else {
            self.findings.push(finding);
        }
    }

    fn suppress(&mut self, finding: Finding) {
        match self
            .suppressed
            .iter_mut()
            .find(|entry| entry.rule_id == finding.rule_id)
        {
            Some(entry) => {
                entry.last = finding.location;
                entry.count = entry.count.saturating_add(1);
            }
            None => self.suppressed.push(Suppressed {
                rule_id: finding.rule_id,
                severity: finding.severity,
                first: finding.location,
                last: finding.location,
                count: 1,
            }),
        }
    }

    /// Move every finding of `other` into this report, keeping `other`'s
    /// order after the findings already here, and fold its suppressed counts
    /// into this report's.
    pub fn append(&mut self, other: Report) {
        let Report {
            findings,
            suppressed,
            ..
        } = other;
        for finding in findings {
            self.push(finding);
        }
        for entry in suppressed {
            match self
                .suppressed
                .iter_mut()
                .find(|mine| mine.rule_id == entry.rule_id)
            {
                Some(mine) => {
                    mine.last = entry.last;
                    mine.count = mine.count.saturating_add(entry.count);
                }
                None => self.suppressed.push(entry),
            }
        }
    }

    /// Iterate over findings.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// The findings a cap turned into counts, one entry per rule.
    pub fn suppressed(&self) -> &[Suppressed] {
        &self.suppressed
    }

    /// Number of findings kept.
    pub fn len(&self) -> usize {
        self.findings.len()
    }

    /// True if no findings were kept or counted.
    pub fn is_empty(&self) -> bool {
        self.findings.is_empty() && self.suppressed.is_empty()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            writeln!(f, "No issues found.")?;
            return Ok(());
        }
        let count = |severity: Severity| {
            let kept = self
                .findings
                .iter()
                .filter(|x| x.severity == severity)
                .count() as u64;
            self.suppressed
                .iter()
                .filter(|x| x.severity == severity)
                .fold(kept, |total, x| total.saturating_add(x.count))
        };
        let (errs, warns, infos) = (
            count(Severity::Error),
            count(Severity::Warning),
            count(Severity::Info),
        );
        writeln!(
            f,
            "Findings: {errs} error(s), {warns} warning(s), {infos} info(s)"
        )?;
        for (i, finding) in self.findings.iter().enumerate() {
            writeln!(f, "{:>4}. {}", i + 1, finding)?;
        }
        for entry in &self.suppressed {
            writeln!(
                f,
                "      [{}] [{}] {} more, first at packet {}, last at packet {}",
                entry.severity, entry.rule_id, entry.count, entry.first.packet, entry.last.packet
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPEATS: usize = 100_000;
    const CAP: usize = 16;

    fn finding(rule: &str, packet: usize) -> Finding {
        Finding::new(Severity::Error, Location::new(packet), rule, "x")
    }

    #[test]
    fn a_capped_report_aggregates_repeats_in_constant_memory() {
        let mut report = Report::with_cap(CAP);
        for packet in 0..REPEATS {
            report.push(finding("sync-byte", packet));
        }
        report.push(finding("other", REPEATS));
        assert_eq!(report.len(), CAP);
        assert_eq!(report.suppressed().len(), 2);
        let sync = &report.suppressed()[0];
        assert_eq!(sync.rule_id, "sync-byte");
        assert_eq!(sync.count, (REPEATS - CAP) as u64);
        assert_eq!(sync.first.packet, CAP);
        assert_eq!(sync.last.packet, REPEATS - 1);
        assert!(alloc::format!("{report}").contains("more, first at packet"));
    }

    #[test]
    fn a_cap_above_the_finding_count_keeps_every_finding() {
        let mut report = Report::with_cap(CAP * 4);
        for packet in 0..CAP * 2 {
            report.push(finding("sync-byte", packet));
        }
        assert_eq!(report.len(), CAP * 2);
        assert!(report.suppressed().is_empty());
    }

    #[test]
    fn appending_a_capped_report_folds_its_counts() {
        let mut part = Report::with_cap(1);
        for packet in 0..4 {
            part.push(finding("r", packet));
        }
        let mut whole = Report::with_cap(1);
        whole.append(part.clone());
        whole.append(part);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole.suppressed()[0].count, 3 + 1 + 3);
    }

    #[test]
    fn at_pid_keeps_a_typed_pid_and_at_track_keeps_32_bits() {
        // Every valid PID is carried as a typed PID, never a widened integer.
        for raw in [0x0000u16, 0x0100, 0x1FFE, 0x1FFF] {
            let pid = Pid::try_new(raw).unwrap();
            assert_eq!(Location::at_pid(7, pid).stream, StreamLocator::Ts(pid));
            assert_eq!(Location::at_pid(7, pid).packet, 7);
        }
        // A track id above 16 bits is not aliased.
        let track = TrackId::new(0x0001_0064);
        assert_eq!(
            Location::at_track(0, track).stream,
            StreamLocator::Track(track)
        );
        // An out-of-range PID cannot be turned into a typed location at all.
        assert!(matches!(
            Pid::try_new(0x2064),
            Err(mpeg_ts::pid::PidOutOfRange { .. })
        ));
    }

    #[test]
    fn a_track_id_and_a_pid_with_the_same_number_are_distinct_locations() {
        let pid = Pid::try_new(0x0100).unwrap();
        let track = TrackId::new(0x0100);
        assert_ne!(
            Location::at_pid(0, pid).stream,
            Location::at_track(0, track).stream
        );
        assert_eq!(Location::new(3).stream, StreamLocator::Unknown);
        // The report still renders the bare number, `0` when unknown.
        use alloc::string::ToString;
        assert_eq!(StreamLocator::Ts(pid).to_string(), "256");
        assert_eq!(StreamLocator::Track(track).to_string(), "256");
        assert_eq!(StreamLocator::Unknown.to_string(), "0");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn location_json_still_carries_the_bare_pid_number() {
        // A TS PID serializes as the integer the old `pid: u32` field held.
        let finding = Finding::new(
            Severity::Error,
            Location::at_pid(42, Pid::try_new(0x0100).unwrap()),
            "sync-byte",
            "bad sync",
        );
        let json = serde_json::to_value(&finding).unwrap();
        assert_eq!(json["location"]["pid"], serde_json::json!(0x0100));
        let back: Finding = serde_json::from_value(json).unwrap();
        assert_eq!(
            back.location.stream,
            StreamLocator::Ts(Pid::try_new(0x100).unwrap())
        );

        // A track id above the PID range is not aliased onto a PID.
        let track = TrackId::new(0x0001_0064);
        let json = serde_json::to_value(StreamLocator::Track(track)).unwrap();
        assert_eq!(json, serde_json::json!(0x0001_0064u32));
        let back: StreamLocator = serde_json::from_value(json).unwrap();
        assert_eq!(back, StreamLocator::Track(track));
    }

    /// The human-readable report is the CLI's default output: its per-severity
    /// counters, its finding count and the `pid=0x….` field are all asserted
    /// literally here, because a swapped counter or a wrong `len()` is
    /// invisible to every structured caller.
    #[test]
    fn display_counts_each_severity_and_len_counts_findings() {
        let mut report = Report::with_cap(CAP);
        for (severity, rule) in [
            (Severity::Error, "e1"),
            (Severity::Error, "e2"),
            (Severity::Warning, "w1"),
            (Severity::Info, "i1"),
            (Severity::Info, "i2"),
            (Severity::Info, "i3"),
        ] {
            report.push(Finding::new(severity, Location::new(1), rule, "message"));
        }

        assert_eq!(report.len(), 6);
        assert_eq!(
            alloc::format!("{report}").lines().next(),
            Some("Findings: 2 error(s), 1 warning(s), 3 info(s)"),
        );
        assert_eq!(Report::with_cap(CAP).len(), 0);
        assert_eq!(
            alloc::format!("{}", Report::with_cap(CAP)).lines().next(),
            Some("No issues found."),
        );
    }

    /// `Finding`'s Display prints the finding's stream as a zero-padded
    /// hexadecimal `pid=0x….` field, and `StreamLocator`'s own `UpperHex`
    /// carries the number it is given — a no-op `UpperHex` would print
    /// `pid=0x`.
    #[test]
    fn display_renders_findings_with_hex_stream_and_location() {
        let pid = Pid::try_new(0x0100).unwrap();
        let finding = Finding::new(
            Severity::Error,
            Location::at_pid(7, pid),
            "sync-byte",
            "bad sync",
        );
        let text = alloc::format!("{finding}");
        assert!(text.contains("packet=7"), "{text}");
        assert!(text.contains("pid=0x0100"), "{text}");
        assert_eq!(alloc::format!("{:04X}", StreamLocator::Ts(pid)), "0100");
        assert_eq!(
            alloc::format!("{:04X}", StreamLocator::Track(TrackId::new(0x0064))),
            "0064",
        );
        assert_eq!(alloc::format!("{:04X}", StreamLocator::Unknown), "0000");
    }
}
