//! Typed DASH-IF CPIX 2.3 document model.
//!
//! Sources: `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` §5.2–6.4
//! and `private/specs-verified/dash/cpix/xsd/cpix.xsd` (all complex types),
//! `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` (the
//! `Data`/`Secret`/`EncryptedValue` nesting and the MACMethod vector variant).
//!
//! §5.2.13.1 requires an unrecognised usage-rule filter to make the rule
//! *unusable* without invalidating the rest of the document. Such children are
//! recorded in [`UsageRule::unknown_filters`] rather than silently dropped.
//!
//! Secret key bytes are zeroized on drop as a best-effort defence: [`KeyBytes`]
//! lends its bytes through [`KeyBytes::as_bytes`], so copies the caller makes
//! of a borrow cannot be traced and wiped by this crate.

use std::fmt;

use broadcast_core::cenc::CencScheme;
use zeroize::Zeroize;

use crate::error::Error;

/// Number of bytes in a CENC key identifier (`KeyIdType`).
const KEY_ID_LEN: usize = 16;
/// Number of bytes in an AES-128 content key or explicit IV.
const AES128_LEN: usize = 16;
/// Number of bytes in an AES-256 document key value.
const AES256_LEN: usize = 32;
/// Accepted key-material lengths (AES-128 content keys and AES-256 keys).
pub(crate) const KEY_LENGTHS: [usize; 2] = [AES128_LEN, AES256_LEN];
/// Number of bytes in an HMAC-SHA512 MAC value.
const MAC_LEN: usize = 64;
/// Length of UUID text: 8-4-4-4-12 hex digits plus four hyphens.
const UUID_TEXT_LEN: usize = KEY_ID_LEN * 2 + UUID_HYPHENS;
/// Number of hyphens in UUID text.
const UUID_HYPHENS: usize = 4;
/// Hyphen offsets in UUID text (RFC 4122 / `KeyIdType`).
const UUID_HYPHEN_OFFSETS: [usize; UUID_HYPHENS] = [8, 13, 18, 23];

/// A CENC key identifier: 16 bytes, conventionally rendered as a UUID.
///
/// The XSD `KeyIdType` pattern (`cpix.xsd`) fixes the textual form; the typed
/// value keeps the bytes, never a raw string.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct KeyId([u8; KEY_ID_LEN]);

impl KeyId {
    /// Build a key id from its 16 bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; KEY_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// The 16 key-id bytes in CENC (big-endian UUID text) order.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; KEY_ID_LEN] {
        &self.0
    }
}

impl TryFrom<&str> for KeyId {
    type Error = Error;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        let invalid = || Error::InvalidField {
            field: "kid",
            detail: crate::error::FieldDetail::Malformed,
        };
        // `KeyIdType`'s UUID form: 8-4-4-4-12 hex digits (§5.2.5). The shared
        // hex codec does the nibble decoding; only the fixed hyphen layout is
        // checked here.
        let bytes = s.as_bytes();
        if bytes.len() != UUID_TEXT_LEN
            || UUID_HYPHEN_OFFSETS
                .iter()
                .any(|i| bytes.get(*i) != Some(&b'-'))
        {
            return Err(invalid());
        }
        let compact: String = s.chars().filter(|c| *c != '-').collect();
        let mut out = [0u8; KEY_ID_LEN];
        broadcast_common::hex::hex_decode_into(&compact, &mut out).map_err(|_| invalid())?;
        Ok(Self(out))
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = broadcast_common::hex::hex_encode(&self.0);
        write!(
            f,
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({self})")
    }
}

/// A 16- or 32-byte symmetric key value (a content key or a document key).
///
/// `Debug` deliberately prints no bytes: secret material must not reach logs.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyBytes(Vec<u8>);

impl KeyBytes {
    /// Wrap key material after checking its length.
    pub fn new(bytes: &[u8]) -> Result<Self, Error> {
        if !KEY_LENGTHS.contains(&bytes.len()) {
            return Err(Error::InvalidField {
                field: "key material",
                detail: crate::error::FieldDetail::Malformed,
            });
        }
        Ok(Self(bytes.to_vec()))
    }

    /// The key bytes. Callers handling secrets must not log this value.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for KeyBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for KeyBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyBytes(<redacted>)")
    }
}

/// A decrypted content key (16 or 32 bytes), redacted in `Debug`.
pub type ContentKeyBytes = KeyBytes;

/// One content key recovered by [`crate::crypto::decrypt_content_key`].
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecryptedKey {
    /// The content key's identifier.
    pub kid: KeyId,
    /// The clear key material.
    pub key: ContentKeyBytes,
}

impl DecryptedKey {
    /// Build a decrypted-key record.
    #[must_use]
    pub fn new(kid: KeyId, key: ContentKeyBytes) -> Self {
        Self { kid, key }
    }

    /// The content key's identifier.
    #[must_use]
    pub fn kid(&self) -> KeyId {
        self.kid
    }

    /// The clear key material.
    #[must_use]
    pub fn key(&self) -> &ContentKeyBytes {
        &self.key
    }
}

impl Drop for DecryptedKey {
    fn drop(&mut self) {
        self.key.0.zeroize();
    }
}

impl fmt::Debug for DecryptedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecryptedKey")
            .field("kid", &self.kid)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// An X.509 certificate carried as base64 DER inside `DeliveryKey`.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct X509Certificate(Vec<u8>);

impl X509Certificate {
    /// Wrap a DER-encoded certificate.
    #[must_use]
    pub fn from_der(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }

    /// The DER bytes.
    #[must_use]
    pub fn as_der(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for X509Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "X509Certificate({} DER bytes)", self.0.len())
    }
}

/// An XML Encryption `EncryptedValue`: algorithm URI plus raw `CipherValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncryptedValue {
    /// The `EncryptionMethod@Algorithm` URI.
    pub algorithm: String,
    /// The `CipherData/CipherValue` bytes (IV || ciphertext for AES-CBC).
    pub cipher_value: Vec<u8>,
}

/// A `pskc:Secret` value: clear key material or an encrypted value with MAC.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SecretValue {
    /// `pskc:PlainValue` (base64-decoded key bytes).
    Plain {
        /// The clear key bytes.
        value: KeyBytes,
    },
    /// `pskc:EncryptedValue` and its optional `pskc:ValueMAC`.
    Encrypted {
        /// The encrypted value.
        encrypted: EncryptedValue,
        /// HMAC-SHA512 over `CipherValue`, when present.
        value_mac: Option<Vec<u8>>,
    },
}

impl EncryptedValue {
    /// Build an encrypted value from its algorithm URI and `CipherValue`.
    #[must_use]
    pub fn new(algorithm: impl Into<String>, cipher_value: Vec<u8>) -> Self {
        Self {
            algorithm: algorithm.into(),
            cipher_value,
        }
    }
}

/// `pskc:AlgorithmParametersType`: one of the schema's mutually exclusive
/// parameter choices, held as typed values rather than XML text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AlgorithmParameters {
    /// The `Suite` text value.
    Suite(String),
    /// `ChallengeFormat` attributes (encoding, min, max, check digits).
    ChallengeFormat {
        /// The required `Encoding` token, retained as text.
        encoding: String,
        /// Required minimum value.
        min: u64,
        /// Required maximum value.
        max: u64,
        /// Whether the optional `CheckDigits` flag was true.
        check_digits: bool,
    },
    /// `ResponseFormat` attributes (encoding, length, check digits).
    ResponseFormat {
        /// The required `Encoding` token, retained as text.
        encoding: String,
        /// Required length.
        length: u64,
        /// Whether the optional `CheckDigits` flag was true.
        check_digits: bool,
    },
    /// A `pskc:Extensions` element carried by the choice.
    Extensions(Extensions),
}

impl AlgorithmParameters {
    /// The schema choice's local name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Suite(_) => "Suite",
            Self::ChallengeFormat { .. } => "ChallengeFormat",
            Self::ResponseFormat { .. } => "ResponseFormat",
            Self::Extensions(_) => "Extensions",
        }
    }
}

broadcast_core::impl_spec_display!(AlgorithmParameters);

/// A typed PIN policy (`pskc:PINPolicyType`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PinPolicy {
    /// Attribute `PINKeyId`, when present.
    pub pin_key_id: Option<String>,
    /// The optional `PINUsageMode` token.
    pub pin_usage_mode: Option<String>,
    /// Attribute `MaxFailedAttempts`, when present.
    pub failed_attempts_allowed: Option<u64>,
    /// Attribute `MinLength`, when present.
    pub min_length: Option<u64>,
    /// Attribute `MaxLength`, when present.
    pub pin_max_length: Option<u64>,
    /// Attribute `PINEncoding`, when present.
    pub pin_encoding: Option<String>,
}

/// A typed key policy (`pskc:PolicyType`), restricted to the schema's
/// recognised children; foreign-namespace children are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Policy {
    /// Local `StartDate` lexical date-time value.
    pub start_date: Option<DateTime>,
    /// Local `ExpiryDate` lexical date-time value.
    pub expiry_date: Option<DateTime>,
    /// Optional typed PIN policy.
    pub pin_policy: Option<PinPolicy>,
    /// `KeyUsage` tokens in document order.
    pub key_usages: Vec<String>,
    /// `NumberOfTransactions`, when present.
    pub number_of_transactions: Option<u64>,
}

/// A typed `pskc:Extensions` element: its `definition` URI plus the local
/// names of its recognised text children. Foreign-namespace children are
/// deliberately not retained as raw XML.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Extensions {
    /// Attribute `definition`, when present.
    pub definition: Option<String>,
    /// Local names and text of children in the PSKC namespace.
    pub children: Vec<(String, String)>,
}

/// A key body shared by `ContentKey` and `DocumentKey` (`cpix:KeyType`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyData {
    /// The optional element id.
    pub id: Option<String>,
    /// The optional inherited RFC 6030 `Algorithm` attribute.
    pub algorithm: Option<String>,
    /// Optional issuer text.
    pub issuer: Option<String>,
    /// Optional `AlgorithmParameters` choice.
    pub algorithm_parameters: Option<AlgorithmParameters>,
    /// Optional `KeyProfileId` text.
    pub key_profile_id: Option<String>,
    /// Optional `KeyReference` text.
    pub key_reference: Option<String>,
    /// Optional friendly name.
    pub friendly_name: Option<String>,
    /// The `Data/Secret` value, when present.
    pub secret: Option<SecretValue>,
    /// Optional `UserId` text.
    pub user_id: Option<String>,
    /// Optional typed key policy.
    pub policy: Option<Policy>,
    /// `Extensions` elements in document order.
    pub extensions: Vec<Extensions>,
}

impl KeyData {
    /// Build a key body with no optional fields and no secret.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: None,
            algorithm: None,
            issuer: None,
            algorithm_parameters: None,
            key_profile_id: None,
            key_reference: None,
            friendly_name: None,
            secret: None,
            user_id: None,
            policy: None,
            extensions: Vec::new(),
        }
    }

    /// Replace [`Self::secret`].
    #[must_use]
    pub fn with_secret(mut self, secret: SecretValue) -> Self {
        self.secret = Some(secret);
        self
    }

    /// Replace [`Self::id`].
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

impl Default for KeyData {
    fn default() -> Self {
        Self::new()
    }
}

/// One `ContentKey` (`cpix:ContentKeyType`, §5.2.5).
#[derive(Debug, Clone, Eq)]
#[non_exhaustive]
pub struct ContentKey {
    /// Element `id`.
    pub id: Option<String>,
    /// CENC key identifier.
    pub kid: KeyId,
    /// Single explicit 128-bit IV, when present.
    pub explicit_iv: Option<[u8; AES128_LEN]>,
    /// True when `explicitIV` was read as legacy UUID text rather than the
    /// schema's `xs:base64Binary` (published `KeyRotation*` vectors); the
    /// writer then writes it back as UUID text, otherwise as base64.
    pub explicit_iv_is_legacy_text: bool,
    /// Root key id for a leaf in a two-level hierarchy.
    pub depends_on_key: Option<KeyId>,
    /// CENC protection-scheme fourCC.
    pub common_encryption_scheme: Option<CencScheme>,
    /// Algorithm, issuer, friendly name and key material.
    pub data: KeyData,
}

// The legacy-text flag describes how the source text encoded the IV, so two
// keys that differ only in that parse warning are different models.
impl PartialEq for ContentKey {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.kid == other.kid
            && self.explicit_iv == other.explicit_iv
            && self.explicit_iv_is_legacy_text == other.explicit_iv_is_legacy_text
            && self.depends_on_key == other.depends_on_key
            && self.common_encryption_scheme == other.common_encryption_scheme
            && self.data == other.data
    }
}

impl ContentKey {
    /// Build a content key with only its mandatory key id.
    #[must_use]
    pub fn new(kid: KeyId) -> Self {
        Self {
            id: None,
            kid,
            explicit_iv: None,
            explicit_iv_is_legacy_text: false,
            depends_on_key: None,
            common_encryption_scheme: None,
            data: KeyData::new(),
        }
    }

    /// Replace [`Self::id`].
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Replace [`Self::explicit_iv`].
    #[must_use]
    pub fn with_explicit_iv(mut self, iv: [u8; AES128_LEN]) -> Self {
        self.explicit_iv = Some(iv);
        self
    }

    /// Replace [`Self::depends_on_key`].
    #[must_use]
    pub fn with_depends_on_key(mut self, kid: KeyId) -> Self {
        self.depends_on_key = Some(kid);
        self
    }

    /// Replace [`Self::common_encryption_scheme`].
    #[must_use]
    pub fn with_common_encryption_scheme(mut self, scheme: CencScheme) -> Self {
        self.common_encryption_scheme = Some(scheme);
        self
    }

    /// Replace [`Self::data`].
    #[must_use]
    pub fn with_data(mut self, data: KeyData) -> Self {
        self.data = data;
        self
    }
}

/// Common attributes of the CPIX list elements.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ListMeta {
    /// Element `id`.
    pub id: Option<String>,
    /// Optional `updateVersion` (stored as text to preserve xs:integer form).
    pub update_version: Option<String>,
}

/// One recipient's delivery entry (`cpix:DeliveryDataType`, §5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeliveryData {
    /// Element `id`.
    pub id: Option<String>,
    /// Optional `updateVersion`.
    pub update_version: Option<String>,
    /// Human-readable name.
    pub name: Option<String>,
    /// Recipient certificate from `DeliveryKey/ds:X509Data/ds:X509Certificate`.
    pub delivery_key: Option<X509Certificate>,
    /// RSA-wrapped document key: algorithm and the parsed key body.
    pub document_key: EncryptedValue,
    /// Other `KeyData` fields parsed from `DocumentKey` (id, issuer, …).
    pub document_key_data: KeyData,
    /// MAC method, when present.
    pub mac_method: Option<MacMethod>,
    /// Free-text description.
    pub description: Option<String>,
    /// Entity that generated the document.
    pub sending_entity: Option<String>,
    /// Sender contact information.
    pub sender_point_of_contact: Option<String>,
    /// Entity able to decrypt these keys.
    pub receiving_entity: Option<String>,
}

impl DeliveryData {
    /// Build a delivery entry for one recipient certificate. The document key
    /// value is the RSA-wrapped blob produced by the caller's key server; no
    /// symmetric key material is created here.
    #[must_use]
    pub fn new(delivery_key: X509Certificate, document_key: EncryptedValue) -> Self {
        Self {
            id: None,
            update_version: None,
            name: None,
            delivery_key: Some(delivery_key),
            document_key,
            document_key_data: KeyData::new(),
            mac_method: None,
            description: None,
            sending_entity: None,
            sender_point_of_contact: None,
            receiving_entity: None,
        }
    }

    /// Replace [`Self::id`].
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Replace [`Self::mac_method`].
    #[must_use]
    pub fn with_mac_method(mut self, method: MacMethod) -> Self {
        self.mac_method = Some(method);
        self
    }

    /// Replace [`Self::document_key_data`].
    #[must_use]
    pub fn with_document_key_data(mut self, data: KeyData) -> Self {
        self.document_key_data = data;
        self
    }
}

/// `pskc:MACMethodType`: the algorithm plus the schema's key-or-reference choice.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MacMethod {
    /// `cpix:Key` (in the CPIX documents) or `pskc:MACKey` child carrying an
    /// `xenc:EncryptedData` value.
    EncryptedKey {
        /// The MAC algorithm URI.
        algorithm: String,
        /// Which schema element carried the encrypted key.
        element: MacKeySource,
        /// The encrypted MAC key.
        encrypted_key: EncryptedValue,
    },
    /// `pskc:MACKeyReference` text child.
    KeyReference {
        /// The MAC algorithm URI.
        algorithm: String,
        /// The referenced MAC key identifier (schema `xs:string`).
        reference: String,
    },
}

impl MacMethod {
    /// The schema variant's local name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EncryptedKey { .. } => "EncryptedKey",
            Self::KeyReference { .. } => "KeyReference",
        }
    }
}

broadcast_core::impl_spec_display!(MacMethod);

/// Which typed element carried a `MACMethod`'s encrypted key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MacKeySource {
    /// The `cpix:Key` element used by the DASH-IF vectors.
    Key,
    /// The `pskc:MACKey` element defined by RFC 6030.
    MacKey,
}

impl MacKeySource {
    /// The schema element's local name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Key => "Key",
            Self::MacKey => "MACKey",
        }
    }
}

broadcast_core::impl_spec_display!(MacKeySource);

/// The root element of a CPIX document (`cpix:CpixType`, §5.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CpixDocument {
    /// Document `id`.
    pub(crate) id: Option<String>,
    /// Protected asset identifier.
    pub(crate) content_id: Option<String>,
    /// Presentation name.
    pub(crate) name: Option<String>,
    /// Target CPIX guideline version (`majorVersion.minorVersion`).
    pub(crate) version: Option<String>,
    /// `DeliveryDataList@id/@updateVersion`.
    pub(crate) delivery_data_meta: ListMeta,
    /// Per-recipient delivery data.
    pub(crate) delivery_data: Vec<DeliveryData>,
    /// `ContentKeyList@id/@updateVersion`.
    pub(crate) content_keys_meta: ListMeta,
    /// Content keys.
    pub(crate) content_keys: Vec<ContentKey>,
    /// `DRMSystemList@id/@updateVersion`.
    pub(crate) drm_systems_meta: ListMeta,
    /// DRM systems.
    pub(crate) drm_systems: Vec<DrmSystem>,
    /// `ContentKeyPeriodList@id/@updateVersion`.
    pub(crate) content_key_periods_meta: ListMeta,
    /// Key rotation periods.
    pub(crate) content_key_periods: Vec<ContentKeyPeriod>,
    /// `ContentKeyUsageRuleList@id/@updateVersion`.
    pub(crate) usage_rules_meta: ListMeta,
    /// Content-key usage rules.
    pub(crate) usage_rules: Vec<UsageRule>,
    /// `UpdateHistoryItemList@id/@updateVersion`.
    pub(crate) update_history_meta: ListMeta,
    /// Update history.
    pub(crate) update_history: Vec<UpdateHistoryItem>,
    /// Recorded, never verified, XML signatures.
    pub(crate) signatures: Vec<SignatureInfo>,
}

impl Default for CpixDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl CpixDocument {
    /// An empty document with no lists and no signatures.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: None,
            content_id: None,
            name: None,
            version: None,
            delivery_data_meta: ListMeta::default(),
            delivery_data: Vec::new(),
            content_keys_meta: ListMeta::default(),
            content_keys: Vec::new(),
            drm_systems_meta: ListMeta::default(),
            drm_systems: Vec::new(),
            content_key_periods_meta: ListMeta::default(),
            content_key_periods: Vec::new(),
            usage_rules_meta: ListMeta::default(),
            usage_rules: Vec::new(),
            update_history_meta: ListMeta::default(),
            update_history: Vec::new(),
            signatures: Vec::new(),
        }
    }

    /// Add one content key to the document.
    pub fn push_content_key(&mut self, key: ContentKey) {
        self.content_keys.push(key);
    }

    /// Add one DRM signalling entry.
    pub fn push_drm_system(&mut self, system: DrmSystem) {
        self.drm_systems.push(system);
    }

    /// Add one content-key usage rule.
    pub fn push_usage_rule(&mut self, rule: UsageRule) {
        self.usage_rules.push(rule);
    }

    /// Add one rotation period.
    pub fn push_content_key_period(&mut self, period: ContentKeyPeriod) {
        self.content_key_periods.push(period);
    }

    /// Add one recipient delivery entry.
    pub fn push_delivery_data(&mut self, data: DeliveryData) {
        self.delivery_data.push(data);
    }

    /// Mutable access to content keys (for oracle/tamper tests).
    pub fn content_keys_mut(&mut self) -> &mut Vec<ContentKey> {
        &mut self.content_keys
    }

    /// Mutable access to one recipient delivery entry (for key-material setup).
    pub fn delivery_data_mut(&mut self, index: usize) -> Option<&mut DeliveryData> {
        self.delivery_data.get_mut(index)
    }

    /// Drop recorded signatures before re-signing or canonicalisation.
    pub fn clear_signatures(&mut self) {
        self.signatures.clear();
    }

    /// Set the document's `version`.
    pub fn set_version(&mut self, version: impl Into<String>) {
        self.version = Some(version.into());
    }

    /// Document `id`.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    /// Protected asset identifier.
    #[must_use]
    pub fn content_id(&self) -> Option<&str> {
        self.content_id.as_deref()
    }
    /// Presentation name.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    /// Target CPIX guideline version.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn delivery_data_list_meta(&self) -> &ListMeta {
        &self.delivery_data_meta
    }
    /// Per-recipient delivery entries.
    #[must_use]
    pub fn delivery_data(&self) -> &[DeliveryData] {
        &self.delivery_data
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn content_key_list_meta(&self) -> &ListMeta {
        &self.content_keys_meta
    }
    /// Content keys.
    #[must_use]
    pub fn content_keys(&self) -> &[ContentKey] {
        &self.content_keys
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn drm_system_list_meta(&self) -> &ListMeta {
        &self.drm_systems_meta
    }
    /// DRM signalling entries.
    #[must_use]
    pub fn drm_systems(&self) -> &[DrmSystem] {
        &self.drm_systems
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn content_key_period_list_meta(&self) -> &ListMeta {
        &self.content_key_periods_meta
    }
    /// Key rotation periods.
    #[must_use]
    pub fn content_key_periods(&self) -> &[ContentKeyPeriod] {
        &self.content_key_periods
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn content_key_usage_rule_list_meta(&self) -> &ListMeta {
        &self.usage_rules_meta
    }
    /// Content-key usage rules.
    #[must_use]
    pub fn usage_rules(&self) -> &[UsageRule] {
        &self.usage_rules
    }
    /// Metadata of the corresponding CPIX list element.
    #[must_use]
    pub fn update_history_item_list_meta(&self) -> &ListMeta {
        &self.update_history_meta
    }
    /// Update-history entries.
    #[must_use]
    pub fn update_history(&self) -> &[UpdateHistoryItem] {
        &self.update_history
    }
    /// Recorded signatures (never verified).
    #[must_use]
    pub fn signatures(&self) -> &[SignatureInfo] {
        &self.signatures
    }

    /// Render the typed model as a CPIX XML document. `ds:Signature` elements
    /// are never emitted, so a signed document cannot be re-signed by this API.
    ///
    /// # Errors
    /// [`Error::Write`] for a writer failure or an unrepresentable value.
    pub fn to_xml(&self) -> Result<Vec<u8>, Error> {
        crate::write::write_document(self)
    }
}

/// HLS playlist a signalling line belongs to (`cpix:PlaylistType`, §5.2.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Playlist {
    /// Master playlist (`#EXT-X-SESSION-KEY`).
    Master,
    /// Media playlist (`#EXT-X-KEY`).
    Media,
}

impl Playlist {
    /// The schema's enumeration token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Media => "media",
        }
    }
}

broadcast_core::impl_spec_display!(Playlist);

/// One `cpix:DRMSystem` (§5.2.7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DrmSystem {
    /// Element `id`.
    pub id: Option<String>,
    /// Optional `updateVersion`.
    pub update_version: Option<String>,
    /// DRM system UUID.
    pub system_id: KeyId,
    /// Content key this system signals for.
    pub kid: KeyId,
    /// Human-readable system name+version.
    pub name: Option<String>,
    /// Full ISOBMFF `pssh` box.
    pub pssh: Option<Vec<u8>>,
    /// Base64-decoded standalone XML fragment for MPD `ContentProtection`.
    pub content_protection_data: Option<Vec<u8>>,
    /// Deprecated raw HLS `EXT-X-KEY` URI data.
    pub uri_ext_x_key: Option<Vec<u8>>,
    /// Base64-decoded full HLS tag lines, at most one per playlist.
    pub hls_signaling_data: Vec<(Option<Playlist>, Vec<u8>)>,
    /// Smooth Streaming `ProtectionHeader` inner text.
    pub smooth_streaming_protection_header_data: Option<String>,
    /// HDS `drmAdditionalHeader` element bytes.
    pub hds_signaling_data: Option<Vec<u8>>,
}

impl DrmSystem {
    /// Build a DRM signalling entry for one system id and content key.
    #[must_use]
    pub fn new(system_id: KeyId, kid: KeyId) -> Self {
        Self {
            id: None,
            update_version: None,
            system_id,
            kid,
            name: None,
            pssh: None,
            content_protection_data: None,
            uri_ext_x_key: None,
            hls_signaling_data: Vec::new(),
            smooth_streaming_protection_header_data: None,
            hds_signaling_data: None,
        }
    }
}

/// One `cpix:ContentKeyPeriod` (§5.2.10).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentKeyPeriod {
    /// Element `id`.
    pub id: Option<String>,
    /// Sequence index (mutually exclusive with `start`/`end`).
    pub index: Option<u64>,
    /// Inclusive interval start.
    pub start: Option<DateTime>,
    /// Exclusive interval end.
    pub end: Option<DateTime>,
}

impl ContentKeyPeriod {
    /// Build a rotation period with an element id and a sequence index.
    #[must_use]
    pub fn new(id: impl Into<String>, index: u64) -> Self {
        Self {
            id: Some(id.into()),
            index: Some(index),
            start: None,
            end: None,
        }
    }
}

/// An `xs:dateTime` value: the parsed instant plus the exact lexical token,
/// which is written back verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DateTime {
    /// The parsed instant.
    pub instant: jiff::Timestamp,
    /// The original lexical form (a validated `xs:dateTime` token).
    pub lexical: String,
}

/// `KeyPeriodFilter@periodId` — an `xs:IDREF` into a `ContentKeyPeriod@id`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyPeriodFilter {
    /// Referenced period id.
    pub period_id: String,
}

impl KeyPeriodFilter {
    /// Build a filter referencing a period id.
    #[must_use]
    pub fn new(period_id: impl Into<String>) -> Self {
        Self {
            period_id: period_id.into(),
        }
    }
}

/// `LabelFilter@label` — a pre-agreed trigger string.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LabelFilter {
    /// The label.
    pub label: String,
}

/// `cpix:VideoFilter` (§5.2.13.4), inclusive pixel range, exclusive `minFps`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VideoFilter {
    /// Minimum encoded width×height.
    pub min_pixels: Option<u64>,
    /// Maximum encoded width×height.
    pub max_pixels: Option<u64>,
    /// HDR flag.
    pub hdr: Option<bool>,
    /// WCG flag.
    pub wcg: Option<bool>,
    /// Minimum nominal frame rate (exclusive).
    pub min_fps: Option<u64>,
    /// Maximum nominal frame rate (inclusive).
    pub max_fps: Option<u64>,
}

/// `cpix:AudioFilter` (§5.2.13.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AudioFilter {
    /// Minimum channel count.
    pub min_channels: Option<u64>,
    /// Maximum channel count.
    pub max_channels: Option<u64>,
}

/// `cpix:BitrateFilter` (§5.2.13.6), bits per second.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BitrateFilter {
    /// Minimum nominal bitrate.
    pub min_bitrate: Option<u64>,
    /// Maximum nominal bitrate.
    pub max_bitrate: Option<u64>,
}

/// One attribute of an unrecognised usage-rule filter.
///
/// The namespace URI is `None` for an unprefixed attribute. The local name
/// and value are preserved exactly as read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownFilterAttr {
    namespace_uri: Option<String>,
    name: String,
    value: String,
}

impl UnknownFilterAttr {
    /// Build an attribute record.
    #[must_use]
    pub fn new(
        namespace_uri: Option<String>,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            namespace_uri,
            name: name.into(),
            value: value.into(),
        }
    }

    /// The attribute's namespace URI, if it was prefixed.
    #[must_use]
    pub fn namespace_uri(&self) -> Option<&str> {
        self.namespace_uri.as_deref()
    }

    /// The attribute's local name.
    #[must_use]
    pub fn local_name(&self) -> &str {
        &self.name
    }

    /// The attribute's value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// A preserved, unrecognised `xs:any` filter child of a usage rule (§5.2.13.1).
///
/// Prefixes are a writer choice: the original namespace URI, local name,
/// attributes and character data are what the model preserves.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownFilter {
    namespace_uri: Option<String>,
    local_name: String,
    attributes: Vec<UnknownFilterAttr>,
    children: Vec<UnknownFilter>,
    text: String,
}

impl UnknownFilter {
    /// Build a filter record.
    #[must_use]
    pub fn new(namespace_uri: Option<String>, local_name: impl Into<String>) -> Self {
        Self {
            namespace_uri,
            local_name: local_name.into(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: String::new(),
        }
    }

    /// The element's namespace URI, if it had one.
    #[must_use]
    pub fn namespace_uri(&self) -> Option<&str> {
        self.namespace_uri.as_deref()
    }

    /// The element's local name, independent of the source prefix.
    #[must_use]
    pub fn local_name(&self) -> &str {
        &self.local_name
    }

    /// All attributes in document order.
    #[must_use]
    pub fn attributes(&self) -> &[UnknownFilterAttr] {
        &self.attributes
    }

    /// Nested child elements in document order.
    #[must_use]
    pub fn children(&self) -> &[UnknownFilter] {
        &self.children
    }

    /// Direct character data.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Add an attribute.
    pub fn push_attribute(&mut self, attr: UnknownFilterAttr) {
        self.attributes.push(attr);
    }

    /// Add a nested child element.
    pub fn push_child(&mut self, child: UnknownFilter) {
        self.children.push(child);
    }

    pub(crate) fn set_text(&mut self, text: String) {
        self.text = text;
    }
}

impl fmt::Display for UnknownFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(uri) = self.namespace_uri.as_deref() {
            write!(f, "{{{uri}}}")?;
        }
        f.write_str(&self.local_name)
    }
}

/// One `cpix:ContentKeyUsageRule` (§5.2.12).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsageRule {
    /// Element `id`.
    pub id: Option<String>,
    /// Content key this rule maps.
    pub kid: KeyId,
    /// Descriptive track-type label (not part of matching).
    pub intended_track_type: Option<String>,
    /// Period filters (OR'd).
    pub key_period_filters: Vec<KeyPeriodFilter>,
    /// Label filters (OR'd).
    pub label_filters: Vec<LabelFilter>,
    /// Video filters (OR'd).
    pub video_filters: Vec<VideoFilter>,
    /// Audio filters (OR'd).
    pub audio_filters: Vec<AudioFilter>,
    /// Bitrate filters (OR'd).
    pub bitrate_filters: Vec<BitrateFilter>,
    /// Unrecognised `xs:any` filter children (§5.2.13.1); any rule carrying
    /// one is unusable for key mapping. Namespace URI, attributes and content
    /// survive a parse/write round-trip.
    pub unknown_filters: Vec<UnknownFilter>,
}

impl UsageRule {
    /// Build a rule mapping one leaf content key.
    #[must_use]
    pub fn new(kid: KeyId) -> Self {
        Self {
            id: None,
            kid,
            intended_track_type: None,
            key_period_filters: Vec::new(),
            label_filters: Vec::new(),
            video_filters: Vec::new(),
            audio_filters: Vec::new(),
            bitrate_filters: Vec::new(),
            unknown_filters: Vec::new(),
        }
    }

    /// Add a period filter.
    pub fn push_key_period_filter(&mut self, filter: KeyPeriodFilter) {
        self.key_period_filters.push(filter);
    }
}

/// One `cpix:UpdateHistoryItem` (§5.2.15).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateHistoryItem {
    /// Element `id`.
    pub id: Option<String>,
    /// Version other elements reference.
    pub update_version: u64,
    /// Monotonically increasing update index.
    pub index: String,
    /// Entity that made the update.
    pub source: String,
    /// When the update was made.
    pub date: DateTime,
}

/// A recorded `ds:Signature`: its `ds:Signature@Id` and the `URI` of every
/// `ds:Reference` in its `ds:SignedInfo` (including references with no URI,
/// recorded as empty).
///
/// Signatures are recorded, never verified, and the writer never emits them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignatureInfo {
    /// The signature's schema-defined `Id` attribute, when present.
    pub id: Option<String>,
    /// The `URI` of each `ds:Reference` in the signature's `ds:SignedInfo`, in
    /// document order; one empty string is recorded for a reference with no
    /// `URI` attribute.
    pub reference_uris: Vec<String>,
}

/// The four mandatory CENC schemes, named from `cpix:CencSchemeType` §5.2.5.
pub fn cenc_scheme_from_str(s: &str) -> Result<CencScheme, Error> {
    match s {
        "cenc" => Ok(CencScheme::Cenc),
        "cbcs" => Ok(CencScheme::Cbcs),
        "cbc1" => Ok(CencScheme::Cbc1),
        "cens" => Ok(CencScheme::Cens),
        _ => Err(Error::InvalidField {
            field: "commonEncryptionScheme",
            detail: crate::error::FieldDetail::UnknownToken,
        }),
    }
}

/// Build a 16-byte explicit IV from `xs:base64Binary` text.
///
/// The published `KeyRotationMultiKey*.xml` vectors instead write UUID text,
/// which is *not* valid `xs:base64Binary`. That legacy form is accepted only
/// on parse and flagged in [`ContentKey::explicit_iv_is_legacy_text`] so
/// callers can report the deviation and the writer can reproduce it.
pub(crate) fn explicit_iv(value: &str) -> Result<([u8; AES128_LEN], bool), Error> {
    let bytes = broadcast_common::base64::base64_decode_strict(value).ok();
    if let Some(bytes) = bytes {
        if bytes.len() == AES128_LEN {
            let mut iv = [0u8; AES128_LEN];
            iv.copy_from_slice(&bytes);
            return Ok((iv, false));
        }
        return Err(Error::InvalidField {
            field: "explicitIV",
            detail: crate::error::FieldDetail::WrongLength {
                found: bytes.len(),
                expected: AES128_LEN,
            },
        });
    }
    let id = KeyId::try_from(value).map_err(|_| Error::InvalidField {
        field: "explicitIV",
        detail: crate::error::FieldDetail::Malformed,
    })?;
    Ok((*id.as_bytes(), true))
}

/// Format an explicit IV as `xs:base64Binary`, or as the legacy UUID text it
/// was read from.
pub(crate) fn explicit_iv_text(iv: &[u8; AES128_LEN], legacy_text: bool) -> String {
    if legacy_text {
        KeyId::from_bytes(*iv).to_string()
    } else {
        broadcast_common::base64::base64_encode(iv)
    }
}

pub(crate) const fn mac_len() -> usize {
    MAC_LEN
}
