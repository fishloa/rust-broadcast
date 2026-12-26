//! Building `ac4_dsi_v1()` from a parsed `ac4_toc()` (ETSI TS 103 190-2
//! V1.3.1 Annex E element-description tables E.6–E.15 and pseudocodes E.3, 25,
//! 26 of TS 103 190-2 §6.3.3.1).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-annex-e-ac4-dsi-v1.md`.

use super::bitrate::Ac4BitrateDsi;
use super::groups::{Ac4SubstreamDsi, Ac4SubstreamGroupDsi};
use super::presentation::{
    Ac4PresentationChannelDsi, Ac4PresentationCoreDsi, Ac4PresentationFilterDsi,
    Ac4PresentationV1Dsi, dsi_core_mode,
};
use super::sf::dsi_sf_multiplier;
use super::{AC4_DSI_VERSION, Ac4DsiPresentation, Ac4DsiV1};
use crate::ac4_toc::{
    Ac4PresentationV1Info, Ac4SubstreamGroupInfo, Ac4SubstreamKind, Ac4Toc, ChannelMode,
};
use alloc::vec::Vec;
use broadcast_core::len::{fit_bits, fit_u8};

/// `presentation_config_v1` for a single substream group (Table E.11).
const CONFIG_V1_SINGLE_GROUP: u8 = 0x1f;
/// `presentation_config_v1 == 0x06`: `b_add_emdf_substreams = 1` and nothing
/// else in the body (§E.10.1).
const CONFIG_V1_EMDF: u8 = 0x06;
/// `presentation_config_v1 == 5`: the counted `n_substream_groups_minus2`
/// form (§E.10.1).
const CONFIG_V1_ARBITRARY: u8 = 5;
/// `n_substream_groups = n_substream_groups_minus2 + 2` (§E.10.1).
const GROUPS_BASE: usize = 2;
/// `channel_groups` array indices of pseudocode E.3 (0..=17).
const GROUP_LR: u32 = 0;
const GROUP_C: u32 = 1;
const GROUP_LS_RS: u32 = 2;
const GROUP_LB_RB: u32 = 3;
const GROUP_TFL_TFR: u32 = 4;
const GROUP_TBL_TBR: u32 = 5;
const GROUP_LFE: u32 = 6;
const GROUP_TSL_TSR: u32 = 7;
const GROUP_TFC: u32 = 9;
const GROUP_TBC: u32 = 10;
const GROUP_TC: u32 = 11;
const GROUP_LFE2: u32 = 12;
const GROUP_BFL_BFR: u32 = 13;
const GROUP_BFC: u32 = 14;
const GROUP_CB: u32 = 15;
const GROUP_LW_RW: u32 = 17;
/// `ch_mode` values compared in pseudocode E.3 / Table 72.
const CH_MODE_MONO: u8 = 0;
const CH_MODE_STEREO: u8 = 1;
const CH_MODE_SURROUND: u8 = 2;
const CH_MODE_SURROUND_LFE: u8 = 3;
const CH_MODE_BACK: u8 = 5;
const CH_MODE_BACK_LFE: u8 = 6;
const CH_MODE_BACK_WIDE: u8 = 7;
const CH_MODE_BACK_WIDE_LFE: u8 = 8;
const CH_MODE_BACK_TOP: u8 = 9;
const CH_MODE_BACK_TOP_LFE: u8 = 10;
const CH_MODE_IMMERSIVE_FIRST: u8 = 11;
/// `ch_mode` 12 (7.1.4) and 14 (9.1.4), the immersive `.1` modes.
const CH_MODE_IMMERSIVE_LFE: u8 = 12;
const CH_MODE_IMMERSIVE_LFE_TOP: u8 = 14;
const CH_MODE_TWENTYTWO: u8 = 15;
/// `pres_ch_mode` (Table 56 `ch_mode`) values that carry an LFE channel:
/// 5.1 (4), 7.1 3/4/0.1 (6), 7.1 5/2/0.1 (8), 7.1 3/2/2.1 (10), 7.1.4 (12),
/// 9.1.4 (14) and 22.2 (15), the `.1` / `1.` layouts of Table 56.
const PRES_CH_MODE_LFE: [u8; 7] = [
    CH_MODE_CORE_SURROUND_LFE,
    CH_MODE_BACK_LFE,
    CH_MODE_BACK_WIDE_LFE,
    CH_MODE_BACK_TOP_LFE,
    CH_MODE_IMMERSIVE_LFE,
    CH_MODE_IMMERSIVE_LFE_TOP,
    CH_MODE_TWENTYTWO,
];
/// Table 71 `ch_mode_core` values: 5.0 (3), 5.1 (4), 5.0.2 core (5),
/// 5.1.2 core (6).
const CH_MODE_CORE_SURROUND: u8 = 3;
const CH_MODE_CORE_SURROUND_LFE: u8 = 4;
const CH_MODE_CORE_ADAPTIVE_A: u8 = 5;
const CH_MODE_CORE_ADAPTIVE_B: u8 = 6;
/// `ch_mode_core` inputs of Table 71 for channel-coded substreams:
/// [11, 13] -> 5.0.2 core, [12, 14] -> 5.1.2 core.
const CH_MODE_CORE_INPUT_A_LO: u8 = 11;
const CH_MODE_CORE_INPUT_A_HI: u8 = 13;
const CH_MODE_CORE_INPUT_B_LO: u8 = 12;
const CH_MODE_CORE_INPUT_B_HI: u8 = 14;
/// `top_channels_present` values of Table 59.
const TOP_PAIRS_SIDE_ONLY: u8 = 1;
const TOP_PAIRS_ALL: u8 = 3;
/// Table 72 `pres_top_channel_pairs` values: 1 when a substream carries
/// `top_channels_present` 1 or 2, 2 when one carries 3.
const TOP_PAIRS_PAIRS_ONLY: u8 = 1;
const TOP_PAIRS_BACK: u8 = 2;
/// `presentation_id` is 5 bits in the DSI (§E.10.1).
const PRESENTATION_ID_MAX: u32 = 31;
/// `n_umx_objects_minus1` is a 6-bit DSI field (§E.11.1).
const N_UMX_OBJECTS_BITS: u32 = 6;

/// Pseudocode E.3's `presentation_v1_channel_groups[0...17]` value (§E.10.3):
/// bit `i` of the returned 18-bit integer is array element `i` (the first
/// sent element is index 17, so it is bit 17).
///
/// Pseudocode E.3 has no term for the LFE channel group (index 6, Table A.27
/// speaker index 11 "LFE"). Per the owner decision of 2026-12-19, the LFE
/// group is set for the `pres_ch_mode` values whose Table 56 layout carries
/// an LFE channel (`PRES_CH_MODE_LFE`); every other term stays spec-literal.
#[must_use]
pub const fn presentation_channel_groups(
    pres_ch_mode: u8,
    pres_top_channel_pairs: u8,
    b_pres_centre_present: bool,
    b_pres_4_back_channels_present: bool,
) -> u32 {
    let mut groups: u32 = 0;
    if pres_ch_mode == CH_MODE_TWENTYTWO {
        groups |= (1 << GROUP_LW_RW)
            | (1 << GROUP_CB)
            | (1 << GROUP_BFC)
            | (1 << GROUP_BFL_BFR)
            | (1 << GROUP_LFE2)
            | (1 << GROUP_TC)
            | (1 << GROUP_TBC)
            | (1 << GROUP_TFC);
    }
    if pres_ch_mode >= CH_MODE_IMMERSIVE_FIRST {
        if pres_top_channel_pairs == TOP_PAIRS_SIDE_ONLY {
            groups |= 1 << GROUP_TSL_TSR;
        }
        if pres_top_channel_pairs == TOP_PAIRS_ALL {
            groups |= (1 << GROUP_TFL_TFR) | (1 << GROUP_TBL_TBR);
        }
        if b_pres_4_back_channels_present {
            groups |= 1 << GROUP_LB_RB;
        }
        if b_pres_centre_present {
            groups |= 1 << GROUP_C;
        }
    }
    if pres_ch_mode >= CH_MODE_SURROUND && pres_ch_mode <= CH_MODE_BACK_TOP_LFE {
        if pres_ch_mode >= CH_MODE_SURROUND_LFE {
            groups |= 1 << GROUP_LS_RS;
        }
        if pres_ch_mode == CH_MODE_BACK || pres_ch_mode == CH_MODE_BACK_LFE {
            groups |= 1 << GROUP_LB_RB;
        }
        if pres_ch_mode == CH_MODE_BACK_WIDE || pres_ch_mode == CH_MODE_BACK_WIDE_LFE {
            groups |= 1 << GROUP_LW_RW;
        }
        if pres_ch_mode == CH_MODE_BACK_TOP || pres_ch_mode == CH_MODE_BACK_TOP_LFE {
            groups |= 1 << GROUP_TFL_TFR;
        }
        groups |= (1 << GROUP_LR) | (1 << GROUP_C);
    }
    if pres_ch_mode == CH_MODE_STEREO {
        groups |= 1 << GROUP_LR;
    }
    if pres_ch_mode == CH_MODE_MONO {
        groups |= 1 << GROUP_C;
    }
    if is_lfe_mode(pres_ch_mode) {
        groups |= 1 << GROUP_LFE;
    }
    groups
}

/// Whether `pres_ch_mode` is one of [`PRES_CH_MODE_LFE`].
const fn is_lfe_mode(pres_ch_mode: u8) -> bool {
    let mut i = 0;
    while i < PRES_CH_MODE_LFE.len() {
        if PRES_CH_MODE_LFE[i] == pres_ch_mode {
            return true;
        }
        i += 1;
    }
    false
}

/// DSI fields that Annex E's encoding rules set from data the `ac4_toc()`
/// does not carry (the `ac4_substream` data, or the encoder's own knowledge),
/// so [`Ac4DsiV1::from_toc`] writes their least-claiming value and lists them
/// in [`Ac4DsiBuild::unsourced_fields`].
///
/// - `bit_rate`, `bit_rate_precision`: Annex E Table E.7 states the "unknown"
///   values (0 and `0xFFFFFFFF`); the mode is the wait-frames rule.
/// - `de_indicator`: Table E.11 sets it from `b_de_data_present` /
///   `b_dialog_max_gain` of the contributing `ac4_substream()` — not in the TOC.
/// - `immersive_audio_indicator`: Table E.11 copies it from
///   `ac4_presentation_substream()` — not in the TOC.
pub const UNSOURCED_DSI_FIELDS: &[&str] = &[
    "bit_rate",
    "bit_rate_precision",
    "de_indicator",
    "immersive_audio_indicator",
];

/// The result of [`Ac4DsiV1::from_toc`]: the record and the names of the
/// fields written without a TOC source ([`UNSOURCED_DSI_FIELDS`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4DsiBuild {
    pub(super) dsi: Ac4DsiV1,
}

impl Ac4DsiBuild {
    /// The built `ac4_dsi_v1()` record.
    #[must_use]
    pub fn dsi(&self) -> &Ac4DsiV1 {
        &self.dsi
    }

    /// Take the record.
    #[must_use]
    pub fn into_dsi(self) -> Ac4DsiV1 {
        self.dsi
    }

    /// DSI field names written without a TOC source
    /// ([`UNSOURCED_DSI_FIELDS`]).
    #[must_use]
    pub fn unsourced_fields(&self) -> &'static [&'static str] {
        UNSOURCED_DSI_FIELDS
    }
}

impl Ac4DsiV1 {
    /// Build the `ac4_dsi_v1()` record from a parsed `ac4_toc()` (the first
    /// sync frame's table of contents).
    ///
    /// Every field follows the Annex E element-description table it is named
    /// after (Table E.6 for the header, E.11 for the presentation, E.15 for
    /// the substream groups, E.7 for the bit rates, E.12/E.13 for the frame
    /// rate info). The presentations of a `bitstream_version` 0 or 1 TOC have
    /// no record here: the DSI of such a TOC lists none.
    #[must_use]
    pub fn from_toc(toc: &Ac4Toc) -> Ac4DsiBuild {
        let header = toc.header();
        let bitrate = Ac4BitrateDsi::unknown(header.wait_frames());
        let program_id = toc
            .program_id()
            .map(|p| (p.short_program_id(), p.program_uuid()));
        let mut presentations = Vec::with_capacity(toc.presentations().len());
        for pres in toc.presentations() {
            if let Ok(Some(dsi)) = presentation_v1(pres, toc) {
                presentations.push(Ac4DsiPresentation::V1(dsi));
            }
        }
        // Only presentation_version 1 is modelled (TS 103 190-1 v0 bodies are
        // not built here): n_presentations counts the records written, so
        // the record is self-consistent. On the committed stream this equals
        // ac4_toc/n_presentations (all presentations are v1).
        let n_presentations = u16::try_from(presentations.len()).unwrap_or(u16::MAX);
        Ac4DsiBuild {
            dsi: Ac4DsiV1 {
                ac4_dsi_version: AC4_DSI_VERSION,
                bitstream_version: header.bitstream_version(),
                fs_index: header.fs_index(),
                frame_rate_index: header.frame_rate_index(),
                n_presentations,
                program_id,
                bitrate,
                presentations,
            },
        }
    }
}

/// Presentation-level helper flags of TS 103 190-2 §6.3.3.1.27–6.3.3.1.30
/// over the presentation's referenced substream groups.
#[derive(Debug, Clone, Copy)]
struct PresentationHelpers {
    /// Pseudocode 25 `pres_ch_mode` (`-1` is `None`).
    pres_ch_mode: Option<u8>,
    /// Pseudocode 26 `pres_ch_mode_core` (`-1` is `None`).
    pres_ch_mode_core: Option<u8>,
    /// §6.3.3.1.29: OR of the `b_4_back_channels_present` flags carried.
    b_pres_4_back_channels_present: bool,
    /// §6.3.3.1.29a: OR of the `b_centre_present` flags carried.
    b_pres_centre_present: bool,
    /// Table 72 `pres_top_channel_pairs`.
    pres_top_channel_pairs: u8,
    /// Any contributing substream is object or A-JOC coded.
    has_obj_or_ajoc: bool,
}

impl PresentationHelpers {
    fn compute(pres: &Ac4PresentationV1Info, toc: &Ac4Toc) -> Self {
        let mut mode: Option<u8> = None;
        let mut mode_core: Option<u8> = None;
        let mut adaptive = false;
        let mut helpers = Self {
            pres_ch_mode: None,
            pres_ch_mode_core: None,
            b_pres_4_back_channels_present: false,
            b_pres_centre_present: false,
            pres_top_channel_pairs: 0,
            has_obj_or_ajoc: false,
        };
        let counted = usize::from(pres.n_substream_groups());
        for &gi in pres.sgi_group_indices().iter().take(counted) {
            let Ok(idx) = usize::try_from(gi) else {
                continue;
            };
            let Some(group) = toc.substream_groups().get(idx) else {
                continue;
            };
            for sub in group.substreams() {
                match sub {
                    Ac4SubstreamKind::Channel(chan) => {
                        let Some(ch) = chan.channel_mode().ch_mode() else {
                            continue;
                        };
                        mode = Some(mode.map_or(ch, |prev| prev.max(ch)));
                        if let Some(ch_core) = core_ch_mode(chan.channel_mode()) {
                            mode_core = Some(mode_core.map_or(ch_core, |prev| prev.max(ch_core)));
                        }
                        helpers.b_pres_4_back_channels_present |=
                            chan.b_4_back_channels_present().unwrap_or(false);
                        helpers.b_pres_centre_present |= chan.b_centre_present().unwrap_or(false);
                        if let Some(top) = chan.top_channels_present() {
                            helpers.pres_top_channel_pairs =
                                top_pair_class(helpers.pres_top_channel_pairs, top);
                        }
                    }
                    Ac4SubstreamKind::Ajoc(ajoc) => {
                        helpers.has_obj_or_ajoc = true;
                        if ajoc.b_static_dmx() {
                            let ch_core = if ajoc.b_lfe() {
                                CH_MODE_CORE_SURROUND_LFE
                            } else {
                                CH_MODE_CORE_SURROUND
                            };
                            mode_core = Some(mode_core.map_or(ch_core, |prev| prev.max(ch_core)));
                        } else {
                            adaptive = true;
                        }
                    }
                    Ac4SubstreamKind::Object(_) => {
                        helpers.has_obj_or_ajoc = true;
                        adaptive = true;
                    }
                }
            }
        }
        helpers.pres_ch_mode = mode;
        if adaptive {
            mode_core = None;
        }
        if mode_core.is_some() && mode_core == mode {
            mode_core = None;
        }
        helpers.pres_ch_mode_core = mode_core;
        helpers
    }
}

/// Table 71 `ch_mode_core` of a channel-coded substream: 5 for `ch_mode` in
/// [11, 13] (5.0.2 core), 6 for [12, 14] (5.1.2 core), otherwise N/A (`None`,
/// the spec's -1: "all other cases N/A -1").
fn core_ch_mode(mode: ChannelMode) -> Option<u8> {
    match mode.ch_mode() {
        Some(c) if c == CH_MODE_CORE_INPUT_A_LO || c == CH_MODE_CORE_INPUT_A_HI => {
            Some(CH_MODE_CORE_ADAPTIVE_A)
        }
        Some(c) if c == CH_MODE_CORE_INPUT_B_LO || c == CH_MODE_CORE_INPUT_B_HI => {
            Some(CH_MODE_CORE_ADAPTIVE_B)
        }
        _ => None,
    }
}

/// Table 72 `pres_top_channel_pairs` accumulation: at least one 3 → 2; else
/// at least one 1 or 2 → 1; else 0.
fn top_pair_class(current: u8, top_channels_present: u8) -> u8 {
    if top_channels_present == TOP_PAIRS_ALL {
        return TOP_PAIRS_BACK;
    }
    if top_channels_present == TOP_PAIRS_SIDE_ONLY || top_channels_present == TOP_PAIRS_BACK {
        return current.max(TOP_PAIRS_PAIRS_ONLY);
    }
    current
}

/// Build one `ac4_presentation_v1_dsi()` from a TOC presentation (§E.10.2
/// Tables E.11–E.14). Returns `None` for a presentation that has no DSI
/// (presentation_version other than 1: only version 1 is built here; the
/// v0 body is TS 103 190-1's own).
fn presentation_v1(
    pres: &Ac4PresentationV1Info,
    toc: &Ac4Toc,
) -> crate::error::Result<Option<Ac4PresentationV1Dsi>> {
    if pres.presentation_version() != 1 {
        return Ok(None);
    }
    let helpers = PresentationHelpers::compute(pres, toc);
    let presentation_config_v1 = match pres.presentation_config() {
        Some(pc) if !pres.b_single_substream_group() => {
            fit_u8(usize::from(pc), "presentation_config_v1")?
        }
        _ => CONFIG_V1_SINGLE_GROUP,
    };
    // §E.10.1: for presentation_config_v1 == 0x06 the body carries only
    // b_add_emdf_substreams = 1 and the emdf substream list (no md_compat,
    // core, filter or substream group fields).
    if presentation_config_v1 == CONFIG_V1_EMDF {
        return Ok(Some(Ac4PresentationV1Dsi {
            presentation_config_v1,
            md_compat: 0,
            presentation_id: None,
            dsi_frame_rate_multiply_info: 0,
            dsi_frame_rate_fraction_info: 0,
            presentation_emdf_version: 0,
            presentation_key_id: 0,
            channel: None,
            b_presentation_core_differs: false,
            core: None,
            filter: None,
            substream_groups: Vec::new(),
            b_multi_pid: None,
            n_substream_groups_minus2: None,
            b_pre_virtualized: false,
            emdf_substreams: pres
                .add_emdf_info()
                .iter()
                .map(|e| super::Ac4EmdfSubstreamDsi {
                    substream_emdf_version: e.emdf_version(),
                    substream_key_id: e.key_id(),
                })
                .collect(),
            bitrate: None,
            alternative: None,
            de_indicator: Some(false),
            immersive_audio_indicator: Some(false),
            extended_presentation_id: None,
        }));
    }
    let md_compat = pres.md_compat().unwrap_or(0);
    let presentation_id = pres
        .presentation_id()
        .map(|id| u8::try_from(id.min(PRESENTATION_ID_MAX)).unwrap_or(0));
    let frame_rate_index = toc.header().frame_rate_index();
    let dsi_frame_rate_multiply_info = pres.frame_rate_multiply().dsi_info(frame_rate_index);
    let dsi_frame_rate_fraction_info = pres.frame_rate_fraction().dsi_info();
    let (presentation_emdf_version, presentation_key_id) = match pres.emdf() {
        Some(e) => (e.emdf_version(), e.key_id()),
        None => (0, 0),
    };
    let channel = build_presentation_channel(&helpers);
    let pres_ch_mode = helpers.pres_ch_mode;
    // §E.10.2 Table E.11: b_presentation_core_differs is true when
    // pres_ch_mode_core (pseudocode 26) is -1 or an A-JOC/object substream
    // is present.
    let b_presentation_core_differs =
        helpers.pres_ch_mode_core.is_none() || helpers.has_obj_or_ajoc;
    let core = if b_presentation_core_differs {
        let coded = helpers.pres_ch_mode_core.is_some();
        let mode = helpers.pres_ch_mode_core.and_then(dsi_core_mode);
        Some(Ac4PresentationCoreDsi {
            b_presentation_core_channel_coded: coded,
            dsi_presentation_channel_mode_core: mode,
        })
    } else {
        None
    };
    let filter = pres
        .b_presentation_filter()
        .then(|| Ac4PresentationFilterDsi {
            b_enable_presentation: pres.b_enable_presentation().unwrap_or(false),
            filter_data: Vec::new(),
        });
    let mut substream_groups = Vec::new();
    for &gi in pres.sgi_group_indices() {
        if let Ok(idx) = usize::try_from(gi)
            && let Some(group) = toc.substream_groups().get(idx)
        {
            substream_groups.push(substream_group_dsi(group, pres_ch_mode, &helpers)?);
        }
    }
    let (b_multi_pid, n_substream_groups_minus2) =
        if presentation_config_v1 == CONFIG_V1_SINGLE_GROUP {
            (None, None)
        } else {
            let m2 = (presentation_config_v1 == CONFIG_V1_ARBITRARY).then(|| {
                u8::try_from(usize::from(pres.n_substream_groups()).saturating_sub(GROUPS_BASE))
                    .unwrap_or(0)
            });
            (Some(pres.b_multi_pid()), m2)
        };
    Ok(Some(Ac4PresentationV1Dsi {
        presentation_config_v1,
        md_compat,
        presentation_id,
        dsi_frame_rate_multiply_info,
        dsi_frame_rate_fraction_info,
        presentation_emdf_version,
        presentation_key_id,
        channel,
        b_presentation_core_differs,
        core,
        filter,
        substream_groups,
        b_multi_pid,
        n_substream_groups_minus2,
        b_pre_virtualized: pres.b_pre_virtualized(),
        emdf_substreams: pres
            .add_emdf_info()
            .iter()
            .map(|e| super::Ac4EmdfSubstreamDsi {
                substream_emdf_version: e.emdf_version(),
                substream_key_id: e.key_id(),
            })
            .collect(),
        bitrate: None,
        alternative: None,
        // de_indicator / immersive_audio_indicator have no TOC source
        // (UNSOURCED_DSI_FIELDS); write the least-claiming false.
        de_indicator: Some(false),
        immersive_audio_indicator: Some(false),
        extended_presentation_id: None,
    }))
}

/// `b_presentation_channel_coded`, `dsi_presentation_ch_mode`,
/// `pres_b_4_back_channels_present`, `pres_top_channel_pairs` and
/// `presentation_v1_channel_groups[]` (§E.10.2 Table E.11).
///
/// `b_presentation_channel_coded` is set when `pres_ch_mode` is not -1
/// (pseudocode 25); `dsi_presentation_ch_mode` is then `pres_ch_mode`, and
/// for `pres_ch_mode` in [11, 14] the `pres_b_*`/`pres_top_channel_pairs`
/// fields come from the presentation-level helpers (§6.3.3.1.29/§6.3.3.1.30).
fn build_presentation_channel(helpers: &PresentationHelpers) -> Option<Ac4PresentationChannelDsi> {
    let ch_mode = helpers.pres_ch_mode?;
    let wide = (super::presentation::CH_MODE_WIDE_FIRST..=super::presentation::CH_MODE_WIDE_LAST)
        .contains(&ch_mode);
    let (b4, top) = if wide {
        (
            Some(helpers.b_pres_4_back_channels_present),
            Some(helpers.pres_top_channel_pairs),
        )
    } else {
        (None, None)
    };
    let groups = presentation_channel_groups(
        ch_mode,
        helpers.pres_top_channel_pairs,
        helpers.b_pres_centre_present,
        helpers.b_pres_4_back_channels_present,
    );
    Some(Ac4PresentationChannelDsi {
        dsi_presentation_ch_mode: ch_mode,
        pres_b_4_back_channels_present: b4,
        pres_top_channel_pairs: top,
        presentation_v1_channel_groups: groups,
    })
}

/// `ac4_substream_group_dsi()` from a TOC substream group (§E.11.2
/// Table E.15).
fn substream_group_dsi(
    group: &Ac4SubstreamGroupInfo,
    pres_ch_mode: Option<u8>,
    helpers: &PresentationHelpers,
) -> crate::error::Result<Ac4SubstreamGroupDsi> {
    let b_channel_coded = group.b_channel_coded();
    let group_content_type = group
        .content_type()
        .map(|ct| super::Ac4SubstreamContentTypeDsi {
            content_classifier: ct.content_classifier(),
            language_tag: Vec::new(),
        });
    let mut substreams = Vec::with_capacity(group.substreams().len());
    for sub in group.substreams() {
        substreams.push(substream_dsi(
            sub,
            b_channel_coded,
            pres_ch_mode,
            helpers,
            group_content_type.clone(),
        )?);
    }
    Ok(Ac4SubstreamGroupDsi {
        b_substreams_present: group.b_substreams_present(),
        b_hsf_ext: group.b_hsf_ext(),
        b_channel_coded,
        n_substreams: fit_u8(usize::from(group.n_lf_substreams()), "n_substreams")?,
        substreams,
    })
}

/// One `ac4_substream_dsi()` (§E.11.1) from a TOC substream.
fn substream_dsi(
    sub: &Ac4SubstreamKind,
    b_channel_coded: bool,
    _pres_ch_mode: Option<u8>,
    _helpers: &PresentationHelpers,
    content_type: Option<super::Ac4SubstreamContentTypeDsi>,
) -> crate::error::Result<Ac4SubstreamDsi> {
    let sf_multiplier = dsi_sf_multiplier(sub.sf_multiplier());
    let bitrate_indicator = sub.bitrate_indicator();
    let (channel, objects) = if b_channel_coded {
        let ch_mode = match sub {
            Ac4SubstreamKind::Channel(chan) => chan.channel_mode(),
            _ => ChannelMode::Reserved(0),
        };
        let mode = ch_mode.ch_mode();
        let groups = mode.map_or(0, |m| {
            let centre = match sub {
                Ac4SubstreamKind::Channel(chan) => chan.b_centre_present().unwrap_or(false),
                _ => false,
            };
            let b4 = match sub {
                Ac4SubstreamKind::Channel(chan) => {
                    chan.b_4_back_channels_present().unwrap_or(false)
                }
                _ => false,
            };
            let top = match sub {
                Ac4SubstreamKind::Channel(chan) => chan.top_channels_present().unwrap_or(0),
                _ => 0,
            };
            presentation_channel_groups(m, top, centre, b4)
        });
        (
            Some(super::Ac4SubstreamChannelDsi {
                channel_groups: groups,
            }),
            None,
        )
    } else {
        let objects = match sub {
            Ac4SubstreamKind::Ajoc(ajoc) => super::Ac4SubstreamObjectDsi {
                b_ajoc: true,
                b_static_dmx: Some(ajoc.b_static_dmx()),
                n_dmx_objects_minus1: (!ajoc.b_static_dmx())
                    .then(|| ajoc.n_fullband_dmx_signals().saturating_sub(1)),
                n_umx_objects_minus1: Some(fit_bits(
                    u64::from(ajoc.n_fullband_upmix_signals().saturating_sub(1)),
                    N_UMX_OBJECTS_BITS,
                    "n_umx_objects_minus1",
                )? as u8),
                b_bed_objects: false,
                b_dynamic_objects: false,
                b_isf_objects: false,
            },
            _ => super::Ac4SubstreamObjectDsi {
                b_ajoc: false,
                b_static_dmx: None,
                n_dmx_objects_minus1: None,
                n_umx_objects_minus1: None,
                b_bed_objects: true,
                b_dynamic_objects: false,
                b_isf_objects: false,
            },
        };
        (None, Some(objects))
    };
    Ok(Ac4SubstreamDsi {
        sf_multiplier,
        bitrate_indicator,
        channel,
        objects,
        content_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E.3 for `pres_ch_mode == 15` (22.2): the 22.2-only channel groups
    /// (Lw Rw, Cb, Bfc, Bfl Bfr, LFE2, Tc, Tbc, Tfc).
    const TWENTYTWO_BASE: u32 = (1 << GROUP_LW_RW)
        | (1 << GROUP_CB)
        | (1 << GROUP_BFC)
        | (1 << GROUP_BFL_BFR)
        | (1 << GROUP_LFE2)
        | (1 << GROUP_TC)
        | (1 << GROUP_TBC)
        | (1 << GROUP_TFC);

    /// `pres_ch_mode` 0..=15 against ETSI TS 103 190-2 Table 56 `channel_mode`
    /// (V1.3.1 §6.3.2.7.2) and Table A.27 (channel group index 6 = LFE, the
    /// `.1` layouts): pseudocode E.3's groups for the layout of each mode,
    /// plus the LFE group the owner decision sets for the LFE modes.
    #[test]
    fn channel_groups_for_every_pres_ch_mode_follow_table_56_and_a_27() {
        let lr = 1 << GROUP_LR;
        let c = 1 << GROUP_C;
        let ls_rs = 1 << GROUP_LS_RS;
        let lb_rb = 1 << GROUP_LB_RB;
        let tfl_tfr = 1 << GROUP_TFL_TFR;
        let lw_rw = 1 << GROUP_LW_RW;
        let lfe = 1 << GROUP_LFE;
        let table: [(u8, u32, bool); 16] = [
            (0, c, false),                        // Mono
            (1, lr, false),                       // Stereo
            (2, lr | c, false),                   // 3.0
            (3, lr | c | ls_rs, false),           // 5.0
            (4, lr | c | ls_rs, true),            // 5.1
            (5, lr | c | ls_rs | lb_rb, false),   // 7.0 3/4/0
            (6, lr | c | ls_rs | lb_rb, true),    // 7.1 3/4/0.1
            (7, lr | c | ls_rs | lw_rw, false),   // 7.0 5/2/0
            (8, lr | c | ls_rs | lw_rw, true),    // 7.1 5/2/0.1
            (9, lr | c | ls_rs | tfl_tfr, false), // 7.0 3/2/2
            (10, lr | c | ls_rs | tfl_tfr, true), // 7.1 3/2/2.1
            (11, 0, false),                       // 7.0.4: helpers only
            (12, 0, true),                        // 7.1.4
            (13, 0, false),                       // 9.0.4
            (14, 0, true),                        // 9.1.4
            (15, TWENTYTWO_BASE, true),           // 22.2
        ];
        for (mode, groups, has_lfe) in table {
            let want = groups | if has_lfe { lfe } else { 0 };
            assert_eq!(
                presentation_channel_groups(mode, 0, false, false),
                want,
                "pres_ch_mode {mode}: Table 56 layout and Table A.27 LFE group"
            );
        }
    }
}
