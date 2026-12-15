//! Caller-supplied hostile-input bounds for CPIX documents.
//!
//! Every preset number is a documented constant of this module. The caller
//! starts from [`broadcast_core::Profile`] and changes any field with its
//! `with_*` setter. `Device` has its own intermediate bounds: it models one
//! service on a phone/TV (few simultaneous keys, one recipient) rather than
//! the many-program `Server` or the multiplex-wide `Headend` sizes.
//!
//! Sources: `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` §5.2 and
//! `private/specs-verified/dash/cpix/xsd/cpix.xsd` (the schema's cardinality).

use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::Profile;

/// Maximum `ContentKey` elements in the embedded preset.
const KEYS_EMBEDDED: usize = 256;
/// Maximum `ContentKey` elements for single-service `Device` playback.
const KEYS_DEVICE: usize = 2_048;
/// Maximum `ContentKey` elements in the server preset.
const KEYS_SERVER: usize = 16_384;
/// Maximum `ContentKey` elements in the headend preset (same capacity as server).
const KEYS_HEADEND: usize = 16_384;
/// Maximum `DRMSystem` elements in the embedded preset.
const DRM_SYSTEMS_EMBEDDED: usize = 128;
/// Maximum `DRMSystem` elements in the server preset.
const DRM_SYSTEMS_DEVICE: usize = 512;
const DRM_SYSTEMS_SERVER: usize = 4_096;
const DRM_SYSTEMS_HEADEND: usize = 4_096;
/// Maximum usage-rule elements in the embedded preset.
const RULES_EMBEDDED: usize = 1_024;
/// Maximum usage-rule elements in the server preset.
const RULES_DEVICE: usize = 8_192;
const RULES_SERVER: usize = 65_536;
const RULES_HEADEND: usize = 65_536;
/// Maximum `ContentKeyPeriod` elements in the embedded preset.
const PERIODS_EMBEDDED: usize = 1_024;
/// Maximum `ContentKeyPeriod` elements in the server preset.
const PERIODS_DEVICE: usize = 8_192;
const PERIODS_SERVER: usize = 65_536;
const PERIODS_HEADEND: usize = 65_536;
/// Maximum `DeliveryData` elements in the embedded preset.
const RECIPIENTS_EMBEDDED: usize = 32;
/// Maximum `DeliveryData` elements for single-service `Device` playback.
const RECIPIENTS_DEVICE: usize = 64;
const RECIPIENTS_SERVER: usize = 4_096;
const RECIPIENTS_HEADEND: usize = 4_096;
/// Maximum `ds:Signature` elements in the embedded preset.
const SIGNATURES_EMBEDDED: usize = 64;
/// Maximum `ds:Signature` elements in the server preset.
const SIGNATURES_DEVICE: usize = 128;
const SIGNATURES_SERVER: usize = 4_096;
const SIGNATURES_HEADEND: usize = 4_096;
/// Maximum `UpdateHistoryItem` elements in the embedded preset.
const HISTORY_EMBEDDED: usize = 64;
/// Maximum `UpdateHistoryItem` elements in the server preset.
const HISTORY_DEVICE: usize = 128;
const HISTORY_SERVER: usize = 4_096;
const HISTORY_HEADEND: usize = 4_096;

/// Hostile-input bounds for one CPIX document read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Bounds applied by the shared bounded XML reader.
    pub xml: XmlLimits,
    /// Most `ContentKey` children across all lists.
    pub max_keys: usize,
    /// Most `DRMSystem` children.
    pub max_drm_systems: usize,
    /// Most `ContentKeyUsageRule` children.
    pub max_rules: usize,
    /// Most `ContentKeyPeriod` children.
    pub max_periods: usize,
    /// Most `DeliveryData` children.
    pub max_recipients: usize,
    /// Most `ds:Signature` children recorded.
    pub max_signatures: usize,
    /// Most `UpdateHistoryItem` children recorded.
    pub max_update_history: usize,
}

impl Limits {
    /// Caller-selected [`Profile`] preset. Every field has a documented
    /// constant above; the XML bounds come from [`XmlLimits::for_profile`].
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            xml: XmlLimits::for_profile(profile),
            max_keys: profile.select(KEYS_EMBEDDED, KEYS_DEVICE, KEYS_SERVER, KEYS_HEADEND),
            max_drm_systems: profile.select(
                DRM_SYSTEMS_EMBEDDED,
                DRM_SYSTEMS_DEVICE,
                DRM_SYSTEMS_SERVER,
                DRM_SYSTEMS_HEADEND,
            ),
            max_rules: profile.select(RULES_EMBEDDED, RULES_DEVICE, RULES_SERVER, RULES_HEADEND),
            max_periods: profile.select(
                PERIODS_EMBEDDED,
                PERIODS_DEVICE,
                PERIODS_SERVER,
                PERIODS_HEADEND,
            ),
            max_recipients: profile.select(
                RECIPIENTS_EMBEDDED,
                RECIPIENTS_DEVICE,
                RECIPIENTS_SERVER,
                RECIPIENTS_HEADEND,
            ),
            max_signatures: profile.select(
                SIGNATURES_EMBEDDED,
                SIGNATURES_DEVICE,
                SIGNATURES_SERVER,
                SIGNATURES_HEADEND,
            ),
            max_update_history: profile.select(
                HISTORY_EMBEDDED,
                HISTORY_DEVICE,
                HISTORY_SERVER,
                HISTORY_HEADEND,
            ),
        }
    }

    /// Replace [`Self::xml`].
    #[must_use]
    pub const fn with_xml(mut self, xml: XmlLimits) -> Self {
        self.xml = xml;
        self
    }

    /// Replace [`Self::max_keys`].
    #[must_use]
    pub const fn with_max_keys(mut self, max_keys: usize) -> Self {
        self.max_keys = max_keys;
        self
    }

    /// Replace [`Self::max_drm_systems`].
    #[must_use]
    pub const fn with_max_drm_systems(mut self, max_drm_systems: usize) -> Self {
        self.max_drm_systems = max_drm_systems;
        self
    }

    /// Replace [`Self::max_rules`].
    #[must_use]
    pub const fn with_max_rules(mut self, max_rules: usize) -> Self {
        self.max_rules = max_rules;
        self
    }

    /// Replace [`Self::max_periods`].
    #[must_use]
    pub const fn with_max_periods(mut self, max_periods: usize) -> Self {
        self.max_periods = max_periods;
        self
    }

    /// Replace [`Self::max_recipients`].
    #[must_use]
    pub const fn with_max_recipients(mut self, max_recipients: usize) -> Self {
        self.max_recipients = max_recipients;
        self
    }

    /// Replace [`Self::max_signatures`].
    #[must_use]
    pub const fn with_max_signatures(mut self, max_signatures: usize) -> Self {
        self.max_signatures = max_signatures;
        self
    }

    /// Replace [`Self::max_update_history`].
    #[must_use]
    pub const fn with_max_update_history(mut self, max_update_history: usize) -> Self {
        self.max_update_history = max_update_history;
        self
    }
}
