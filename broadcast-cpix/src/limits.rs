//! Caller-supplied hostile-input bounds for CPIX documents.
//!
//! Every preset number is a documented constant of this module. The caller
//! starts from [`Profile`] and changes any field with its `with_*` setter.
//!
//! Sources: `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` §5.2 and
//! `private/specs-verified/dash/cpix/xsd/cpix.xsd` (the schema's cardinality).

use broadcast_common::xml_chars::XmlLimits;

/// Deployment class the caller selects for a [`Limits`] preset.
///
/// This is a preset selector, not a CPIX specification enum, so it has no
/// `name()`/`Display`: the values describe deployment classes, not wire tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
    /// Constrained packager/key-client preset.
    Embedded,
    /// Server-side key-management preset.
    Server,
}

/// Maximum `ContentKey` elements in the embedded preset.
const KEYS_EMBEDDED: usize = 256;
/// Maximum `ContentKey` elements in the server preset.
const KEYS_SERVER: usize = 16_384;
/// Maximum `DRMSystem` elements in the embedded preset.
const DRM_SYSTEMS_EMBEDDED: usize = 128;
/// Maximum `DRMSystem` elements in the server preset.
const DRM_SYSTEMS_SERVER: usize = 4_096;
/// Maximum usage-rule elements in the embedded preset.
const RULES_EMBEDDED: usize = 1_024;
/// Maximum usage-rule elements in the server preset.
const RULES_SERVER: usize = 65_536;
/// Maximum `ContentKeyPeriod` elements in the embedded preset.
const PERIODS_EMBEDDED: usize = 1_024;
/// Maximum `ContentKeyPeriod` elements in the server preset.
const PERIODS_SERVER: usize = 65_536;
/// Maximum `DeliveryData` elements in the embedded preset.
const RECIPIENTS_EMBEDDED: usize = 32;
/// Maximum `DeliveryData` elements in the server preset.
const RECIPIENTS_SERVER: usize = 4_096;
/// Maximum `ds:Signature` elements in the embedded preset.
const SIGNATURES_EMBEDDED: usize = 64;
/// Maximum `ds:Signature` elements in the server preset.
const SIGNATURES_SERVER: usize = 4_096;
/// Maximum `UpdateHistoryItem` elements in the embedded preset.
const HISTORY_EMBEDDED: usize = 64;
/// Maximum `UpdateHistoryItem` elements in the server preset.
const HISTORY_SERVER: usize = 4_096;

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
        let core = match profile {
            Profile::Embedded => broadcast_core::Profile::Embedded,
            Profile::Server => broadcast_core::Profile::Server,
        };
        let embedded = matches!(profile, Profile::Embedded);
        Self {
            xml: XmlLimits::for_profile(core),
            max_keys: if embedded { KEYS_EMBEDDED } else { KEYS_SERVER },
            max_drm_systems: if embedded {
                DRM_SYSTEMS_EMBEDDED
            } else {
                DRM_SYSTEMS_SERVER
            },
            max_rules: if embedded {
                RULES_EMBEDDED
            } else {
                RULES_SERVER
            },
            max_periods: if embedded {
                PERIODS_EMBEDDED
            } else {
                PERIODS_SERVER
            },
            max_recipients: if embedded {
                RECIPIENTS_EMBEDDED
            } else {
                RECIPIENTS_SERVER
            },
            max_signatures: if embedded {
                SIGNATURES_EMBEDDED
            } else {
                SIGNATURES_SERVER
            },
            max_update_history: if embedded {
                HISTORY_EMBEDDED
            } else {
                HISTORY_SERVER
            },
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
