//! The set of elementary streams a TS-over-HTTP connection's PAT/PMT declares, and the limits
//! that bound how long the first `Event::Tracks` waits for them to resolve (DESIGN.md, Audit
//! round 5 F1).

use alloc::collections::{BTreeMap, BTreeSet};
use core::time::Duration;

use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::{aac, ac3, dts, enhanced_ac3};
use dvb_si::tables::AnyTableSection;
use dvb_si::tables::pmt::{PmtStream, StreamType};
use mpeg_ts::pid::{Pid, well_known};
use mpeg_ts::resync::TsResync;
use mpeg_ts::ts::TsHeader;

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride
/// (the values `TsResync` always used).
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::new(
    match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    },
    &mpeg_ts::resync::PacketStride::ALL,
    mpeg_ts::resync::Unlocked::KeepWindow,
);

/// Distinct section-gate keys the demux retains: this application's chosen
/// bound, kept at the value the library used to impose.
const SI_GATE_CAPACITY: core::num::NonZeroUsize = match core::num::NonZeroUsize::new(65_536) {
    Some(n) => n,
    None => core::num::NonZeroUsize::MIN,
};

/// How long, after the last stream resolved (or the hold began), the hold still waits for a
/// stream that has not sent a packet yet, in media time and on the session clock. Measured on the
/// committed captures as the gap between consecutive stream resolutions: audio resolves 0.16 s to
/// 0.48 s of media after the first video (`ts/h264-aac-40s.ts` 0.48 s, `ts/france2.ts` 0.32 s,
/// the TF1 capture 0.16 s) and the slowest later stream, a sparse stream_type 6 PID, resolves
/// 0.44 s after the previous one (`ts/france2.ts`, 0.32 s to 0.76 s); `zenith-live` rai-gulp and
/// rai-news-24 resolve the audio 0.32 s after the video. Half a second covers every measured gap.
pub(crate) const SETTLE_US: u64 = 500_000;

/// Limits on the initial-track hold, counted from the first media of a connection. Measured on
/// the committed captures, every declared stream had resolved within 0.76 s of media and 0.9 MB
/// for a single programme (`ts/france2.ts`, the TF1 capture) and within 1.76 s and 1.5 MB for a
/// 30-stream multiplex (`ts/france-tnt-uhf32-video-head-6-mb.ts`); the defaults in
/// [`crate::events`] leave roughly 1.7x headroom over the worst case and stay below the 5 s stall
/// notice. The quiet limit is input bytes without any further stream resolving after which the
/// hold gives up on the streams still unresolved (scrambled or mis-framed, or sparse data that
/// never completes an access unit): the longest gap between two resolutions on the committed
/// captures is 0.46 MB (`ts/france2.ts`) and 0.92 MB between the first two bursts of the
/// 30-stream multiplex, which then announces in two steps; `crypto/csa2-plain.ts` resolves nothing
/// for 0.56 MB.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HoldLimits {
    pub(crate) max_input_bytes: usize,
    pub(crate) quiet_input_bytes: usize,
    pub(crate) max_media: Option<Duration>,
    pub(crate) max_wall: Option<Duration>,
}

impl HoldLimits {
    pub(crate) fn from_config(config: &crate::events::Config) -> Self {
        Self {
            max_input_bytes: config.tracks_hold_max_input_bytes,
            quiet_input_bytes: config.tracks_hold_quiet_input_bytes,
            max_media: config.tracks_hold_max_media,
            max_wall: config.tracks_hold_max_wall,
        }
    }

    pub(crate) fn disabled(&self) -> bool {
        self.max_media.is_none() || self.max_wall.is_none()
    }

    pub(crate) fn reached(
        &self,
        input_bytes: usize,
        quiet_bytes: usize,
        media_us: u64,
        wall: Duration,
    ) -> bool {
        input_bytes >= self.max_input_bytes
            || quiet_bytes >= self.quiet_input_bytes
            || self
                .max_media
                .is_some_and(|limit| Duration::from_micros(media_us) >= limit)
            || self.max_wall.is_some_and(|limit| wall >= limit)
    }
}

const NETWORK_PROGRAM_NUMBER: u16 = 0;

pub(crate) use crate::events::StreamKind;

/// Audio carried as `PesPrivateData` (stream_type 0x06) is identified by its ES_info descriptor
/// (ETSI TS 101 154 §4.1.6, EN 300 468 Annex D).
const PRIVATE_AUDIO_DESCRIPTORS: [u8; 4] = [ac3::TAG, enhanced_ac3::TAG, aac::TAG, dts::TAG];

fn kind_of(stream: &PmtStream<'_>) -> Option<StreamKind> {
    if stream.stream_type.is_video() {
        Some(StreamKind::Video)
    } else if stream.stream_type.is_audio()
        || (stream.stream_type == StreamType::PesPrivateData
            && PRIVATE_AUDIO_DESCRIPTORS
                .iter()
                .any(|t| stream.es_info.contains_tag(*t)))
    {
        Some(StreamKind::Audio)
    } else {
        None
    }
}

pub(crate) struct DeclaredStreams {
    resync: TsResync,
    si: SiDemux,
    programs: BTreeSet<u16>,
    seen_pmts: BTreeSet<u16>,
    declared: BTreeSet<Pid>,
    sent: BTreeSet<Pid>,
    kinds: BTreeMap<Pid, StreamKind>,
    pmt_pids: BTreeMap<u16, BTreeSet<Pid>>,
}

impl DeclaredStreams {
    pub(crate) fn new() -> Self {
        Self {
            resync: TsResync::new(RESYNC),
            si: SiDemux::new(
                SiDemuxConfig::new(SI_GATE_CAPACITY)
                    .with_dvb_si_pids(false)
                    .with_pid(well_known::PAT),
            ),
            programs: BTreeSet::new(),
            seen_pmts: BTreeSet::new(),
            declared: BTreeSet::new(),
            sent: BTreeSet::new(),
            kinds: BTreeMap::new(),
            pmt_pids: BTreeMap::new(),
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        for packet in self.resync.feed(bytes) {
            if let Ok(header) = TsHeader::parse(&packet)
                && header.has_payload()
                && !header.tei
            {
                self.sent.insert(header.pid);
            }
            for event in self.si.feed(&packet) {
                match event.table_section() {
                    Ok(AnyTableSection::PatSection(pat)) => {
                        self.programs = pat
                            .entries
                            .iter()
                            .filter(|e| e.program_number != NETWORK_PROGRAM_NUMBER)
                            .map(|e| e.program_number)
                            .collect();
                    }
                    Ok(AnyTableSection::PmtSection(pmt)) => {
                        self.seen_pmts.insert(pmt.program_number);
                        self.declared
                            .extend(pmt.streams.iter().map(|s| s.elementary_pid));
                        let previous = self
                            .pmt_pids
                            .insert(
                                pmt.program_number,
                                pmt.streams.iter().map(|s| s.elementary_pid).collect(),
                            )
                            .unwrap_or_default();
                        for pid in previous {
                            self.kinds.remove(&pid);
                        }
                        self.kinds.extend(
                            pmt.streams
                                .iter()
                                .filter_map(|s| kind_of(s).map(|k| (s.elementary_pid, k))),
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    /// The audio/video streams the PMTs declare, by PID.
    pub(crate) fn kinds(&self) -> &BTreeMap<Pid, StreamKind> {
        &self.kinds
    }

    fn pmts_complete(&self) -> bool {
        !self.programs.is_empty() && self.programs.is_subset(&self.seen_pmts)
    }

    pub(crate) fn all_resolved(&self, resolved: &BTreeSet<Pid>) -> bool {
        self.pmts_complete() && self.declared.is_subset(resolved)
    }

    /// Every declared stream that has carried at least one payload packet has resolved; a
    /// declared stream that has sent nothing is not waited for.
    pub(crate) fn active_resolved(&self, resolved: &BTreeSet<Pid>) -> bool {
        self.pmts_complete()
            && self
                .declared
                .iter()
                .all(|pid| !self.sent.contains(pid) || resolved.contains(pid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: HoldLimits = HoldLimits {
        max_input_bytes: 4096,
        quiet_input_bytes: 512,
        max_media: Some(Duration::from_micros(3_000)),
        max_wall: Some(Duration::from_micros(2_000)),
    };
    const NO_TIME: Duration = Duration::ZERO;

    fn below(limit: Option<Duration>) -> Duration {
        Duration::from_micros(Duration::as_micros(&limit.unwrap_or_default()) as u64)
            .saturating_sub(Duration::from_micros(1))
    }

    #[test]
    fn each_limit_fires_alone_at_its_boundary() {
        let l = LIMITS;
        assert!(!l.reached(0, 0, 0, NO_TIME));
        assert!(!l.reached(l.max_input_bytes - 1, 0, 0, NO_TIME));
        assert!(l.reached(l.max_input_bytes, 0, 0, NO_TIME));
        assert!(!l.reached(0, l.quiet_input_bytes - 1, 0, NO_TIME));
        assert!(l.reached(0, l.quiet_input_bytes, 0, NO_TIME));
        let media = l.max_media.expect("a media limit");
        assert!(!l.reached(
            0,
            0,
            u64::try_from(media.as_micros() - 1).expect("below"),
            NO_TIME
        ));
        assert!(l.reached(0, 0, u64::try_from(media.as_micros()).expect("at"), NO_TIME));
        assert!(!l.reached(0, 0, 0, below(l.max_wall)));
        assert!(l.reached(0, 0, 0, l.max_wall.expect("a wall limit")));
    }

    #[test]
    fn every_pat_program_needs_its_pmt_before_the_hold_can_end() {
        let mut declared = DeclaredStreams::new();
        declared.programs = [1u16, 2].into_iter().collect();
        declared.seen_pmts = [1u16].into_iter().collect();
        assert!(!declared.pmts_complete());
        assert!(!declared.all_resolved(&BTreeSet::new()));
        assert!(!declared.active_resolved(&BTreeSet::new()));
        declared.seen_pmts = [1u16, 2].into_iter().collect();
        assert!(declared.pmts_complete());
        assert!(declared.all_resolved(&BTreeSet::new()));
        assert!(declared.active_resolved(&BTreeSet::new()));

        let none = DeclaredStreams::new();
        assert!(!none.pmts_complete());
        assert!(!none.all_resolved(&BTreeSet::new()));
        assert!(!none.active_resolved(&BTreeSet::new()));
    }

    #[test]
    fn a_missing_wall_or_media_limit_disables_the_hold() {
        assert!(!LIMITS.disabled());
        assert!(
            HoldLimits {
                max_wall: None,
                ..LIMITS
            }
            .disabled()
        );
        assert!(
            HoldLimits {
                max_media: None,
                ..LIMITS
            }
            .disabled()
        );
    }
}
