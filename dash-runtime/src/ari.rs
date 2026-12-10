//! Addressable Resource Index tracks (ISO/IEC 23009-1:2026 Annex M): the
//! per-chunk sizes, qualities, SAP and loss facts of a CMAF Switching Set,
//! indexed by time for the client's selection.
//!
//! **Spec:** M.1 (the ARI track is time-aligned with the Switching Set and
//! every sample is a sync sample), M.2.1 (a sample's time equals the
//! `baseMediaDecodeTime` of the chunks it describes), M.2.3 (semantics),
//! M.3 (delivered as a regular Adaptation Set; the client implements the
//! metadata processor). Box syntax is `isobmff::cmaf_ari`. Verbatim text:
//! `private/specs-verified/dash/23009-1-2026/annex-m-ari-track.md`.
//!
//! M.3 does not say how an MPD ties the ARI Adaptation Set to its Switching
//! Set, so the host names the ARI track and feeds its samples; the index
//! answers, for a chunk time, what each indexed track (by `track_ID`, the
//! key of the Switching Set's init segments) costs and offers. No public
//! ARI track exists: this is built from the syntax alone.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use broadcast_core::ParseWith;
use isobmff::cmaf_ari::{AriTrackChunk, CmafAriConfigurationBox, CmafAriSample};

/// One indexed track's chunk at a time, for selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AriCandidate<'a> {
    /// `track_ID`.
    pub track_id: u32,
    /// The chunk record.
    pub chunk: &'a AriTrackChunk,
}

/// The samples of one ARI track, by media time in the track's timescale.
#[derive(Debug, Clone)]
pub struct AriIndex {
    config: CmafAriConfigurationBox,
    samples: BTreeMap<u64, CmafAriSample>,
    max_samples: NonZeroUsize,
}

impl AriIndex {
    /// An index over the track described by `config` (its `cari` entry's
    /// `carc`), keeping at most `max_samples` samples (the oldest leave
    /// first).
    #[must_use]
    pub fn new(config: CmafAriConfigurationBox, max_samples: NonZeroUsize) -> Self {
        Self {
            config,
            samples: BTreeMap::new(),
            max_samples,
        }
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &CmafAriConfigurationBox {
        &self.config
    }

    /// Add the sample at `time` (its decode time, equal to the described
    /// chunks' `baseMediaDecodeTime`).
    ///
    /// # Errors
    /// The sample does not have the configuration's layout.
    pub fn push(&mut self, time: u64, sample: &[u8]) -> Result<(), isobmff::Error> {
        let parsed = CmafAriSample::parse_with(sample, &self.config)?;
        self.samples.insert(time, parsed);
        while self.samples.len() > self.max_samples.get() {
            self.samples.pop_first();
        }
        Ok(())
    }

    /// Samples held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether no sample is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The chunk of `track_id` whose time is `time`.
    #[must_use]
    pub fn chunk(&self, track_id: u32, time: u64) -> Option<&AriTrackChunk> {
        self.samples.get(&time)?.chunk_of(&self.config, track_id)
    }

    /// Every indexed track's chunk at `time`, in configuration order.
    #[must_use]
    pub fn candidates(&self, time: u64) -> Vec<AriCandidate<'_>> {
        let Some(sample) = self.samples.get(&time) else {
            return Vec::new();
        };
        self.config
            .track_ids()
            .iter()
            .zip(sample.chunks())
            .map(|(&track_id, chunk)| AriCandidate { track_id, chunk })
            .collect()
    }

    /// The tracks whose chunk at `time` is not lost, starts with a SAP of
    /// type 1 to 3 (a switch point, M.2.3), and has the largest first
    /// `quality` that fits `max_bytes`; ties go to the smaller chunk.
    #[must_use]
    pub fn best_switch_target(&self, time: u64, max_bytes: u32) -> Option<AriCandidate<'_>> {
        const MAX_SWITCH_SAP: u8 = 3;
        self.candidates(time)
            .into_iter()
            .filter(|c| !c.chunk.loss())
            .filter(|c| (1..=MAX_SWITCH_SAP).contains(&c.chunk.sap_type()))
            .filter(|c| c.chunk.size() <= max_bytes)
            .max_by_key(|c| {
                (
                    c.chunk.qualities().first().copied().unwrap_or(0),
                    core::cmp::Reverse(c.chunk.size()),
                )
            })
    }
}
