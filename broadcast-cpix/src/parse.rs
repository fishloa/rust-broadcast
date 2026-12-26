//! CPIX 2.3 XML document to typed model (§5.2, §6.1).
//!
//! UTF-16 BOMs are transcoded with `core::char::decode_utf16` before the
//! bounded XML reader sees the bytes; UTF-8 with or without a BOM passes
//! through unchanged.

use broadcast_common::xml::{Elem, Namespace, read_tree};
use broadcast_core::ParseWith;
use broadcast_core::error::LimitExceeded;

use crate::error::{Base64Kind, Error, FieldDetail};
use crate::limits::Limits;
use crate::model::*;

/// CPIX namespace (`cpix-2.3-dashif.md` §2).
pub const NS_CPIX: &str = "urn:dashif:org:cpix";
/// PSKC namespace (RFC 6030, reused by §6.1).
pub const NS_PSKC: &str = "urn:ietf:params:xml:ns:keyprov:pskc";
/// XML Encryption namespace (`xenc-schema.xsd`).
pub const NS_XENC: &str = "http://www.w3.org/2001/04/xmlenc#";
/// XML Signature namespace (`xmldsig-core-schema.xsd`).
pub const NS_DS: &str = "http://www.w3.org/2000/09/xmldsig#";

/// Namespace classifier for the four CPIX-relevant namespaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    /// No namespace.
    None,
    /// CPIX target namespace.
    Cpix,
    /// PSKC key-container namespace.
    Pskc,
    /// XML Encryption namespace.
    Xenc,
    /// XML Signature namespace.
    Ds,
    /// Any other namespace.
    Other,
}

impl Namespace for Ns {
    const TARGET: Self = Self::Cpix;
    const NONE: Self = Self::None;

    fn classify(uri: &str) -> Self {
        match uri {
            NS_CPIX => Self::Cpix,
            NS_PSKC => Self::Pskc,
            NS_XENC => Self::Xenc,
            NS_DS => Self::Ds,
            _ => Self::Other,
        }
    }

    fn keeps_uri(self) -> bool {
        self == Self::Other
    }
}

impl Ns {
    fn uri(self) -> Option<&'static str> {
        match self {
            Self::None | Self::Other => None,
            Self::Cpix => Some(NS_CPIX),
            Self::Pskc => Some(NS_PSKC),
            Self::Xenc => Some(NS_XENC),
            Self::Ds => Some(NS_DS),
        }
    }

    fn uri_or(self, kept: Option<&String>) -> Option<String> {
        self.uri().map(str::to_owned).or_else(|| kept.cloned())
    }
}

/// Length of a `±HH:MM` timezone suffix.
const TZ_LEN: usize = 6;
/// Index of the colon in a `±HH:MM` suffix after its sign.
const COLON_INDEX: usize = 2;
const UTF16LE_BOM: [u8; 2] = [0xFF, 0xFE];
const UTF16BE_BOM: [u8; 2] = [0xFE, 0xFF];
const ROOT: &str = "CPIX";
/// The usage-rule filters §5.2.13 defines; any other child is unrecognised.
const KNOWN_FILTERS: [&str; 5] = [
    "KeyPeriodFilter",
    "LabelFilter",
    "VideoFilter",
    "AudioFilter",
    "BitrateFilter",
];

fn child_in<'a>(e: &'a Elem<Ns>, ns: Ns, name: &str) -> Option<&'a Elem<Ns>> {
    e.children.iter().find(|c| c.ns == ns && c.name == name)
}

fn children_in<'a>(e: &'a Elem<Ns>, ns: Ns, name: &str) -> Vec<&'a Elem<Ns>> {
    e.children
        .iter()
        .filter(|c| c.ns == ns && c.name == name)
        .collect()
}

struct Counter {
    keys: usize,
    drm_systems: usize,
    rules: usize,
    periods: usize,
    recipients: usize,
    signatures: usize,
    history: usize,
}

impl Counter {
    fn new() -> Self {
        Self {
            keys: 0,
            drm_systems: 0,
            rules: 0,
            periods: 0,
            recipients: 0,
            signatures: 0,
            history: 0,
        }
    }

    fn admit(field: &'static str, n: &mut usize, cap: usize) -> Result<(), Error> {
        *n += 1;
        if *n > cap {
            Err(Error::Limit(LimitExceeded::new(
                field,
                cap.try_into().unwrap_or(u64::MAX),
                (*n).try_into().unwrap_or(u64::MAX),
            )))
        } else {
            Ok(())
        }
    }
}

fn b64(field: &'static str, text: &str) -> Result<Vec<u8>, Error> {
    broadcast_common::base64::base64_decode_lenient(text).map_err(|e| {
        let kind = match e {
            broadcast_common::base64::Base64DecodeError::InvalidByte { .. } => {
                Base64Kind::InvalidByte
            }
            broadcast_common::base64::Base64DecodeError::InvalidLength { .. } => {
                Base64Kind::InvalidLength
            }
            broadcast_common::base64::Base64DecodeError::InvalidLastSymbol { .. } => {
                Base64Kind::InvalidLastSymbol
            }
            _ => Base64Kind::InvalidByte,
        };
        Error::Base64 { field, kind }
    })
}

fn req_attr<'a>(e: &'a Elem<Ns>, name: &'static str) -> Result<&'a str, Error> {
    e.attr(name).ok_or(Error::InvalidField {
        field: name,
        detail: FieldDetail::Missing,
    })
}

fn u64_attr(e: &Elem<Ns>, name: &'static str) -> Result<Option<u64>, Error> {
    e.attr(name)
        .map(|v| {
            v.parse().map_err(|_| Error::InvalidField {
                field: name,
                detail: FieldDetail::Malformed,
            })
        })
        .transpose()
}

fn bool_attr(e: &Elem<Ns>, name: &'static str) -> Result<Option<bool>, Error> {
    e.attr(name)
        .map(|v| match v {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(Error::InvalidField {
                field: name,
                detail: FieldDetail::Malformed,
            }),
        })
        .transpose()
}

fn date_attr(e: &Elem<Ns>, name: &'static str) -> Result<Option<DateTime>, Error> {
    e.attr(name).map(parse_datetime).transpose()
}

fn parse_datetime(v: &str) -> Result<DateTime, Error> {
    let invalid = || Error::DateTime {
        field: "xs:dateTime",
        detail: v.to_owned(),
    };
    if v.contains(' ') {
        return Err(invalid());
    }
    let parse_as = |text: String| -> Option<jiff::Timestamp> {
        text.parse::<jiff::Timestamp>().ok().or_else(|| {
            let dt = text.parse::<jiff::civil::DateTime>().ok()?;
            jiff::tz::TimeZone::UTC.to_timestamp(dt).ok()
        })
    };
    let instant = parse_as(v.to_owned())
        .or_else(|| {
            let trimmed = v.strip_suffix('Z')?;
            parse_as(format!("{trimmed}+00:00"))
        })
        .or_else(|| {
            let (base, zone) = v.split_at(v.len().checked_sub(TZ_LEN)?);
            if !zone.starts_with('+') && !zone.starts_with('-') {
                return None;
            }
            let (sign, digits) = zone.split_at(1);
            if digits.as_bytes().get(COLON_INDEX) != Some(&b':')
                || !digits
                    .bytes()
                    .enumerate()
                    .all(|(i, c)| i == COLON_INDEX || c.is_ascii_digit())
            {
                return None;
            }
            parse_as(format!("{base}{sign}{}", digits.replace(':', "")))
        })
        .ok_or_else(invalid)?;
    Ok(DateTime {
        instant,
        lexical: v.to_owned(),
    })
}

fn parse_xenc(e: &Elem<Ns>) -> Result<EncryptedValue, Error> {
    let method = child_in(e, Ns::Xenc, "EncryptionMethod").ok_or(Error::InvalidField {
        field: "EncryptionMethod",
        detail: FieldDetail::Missing,
    })?;
    let data = child_in(e, Ns::Xenc, "CipherData").ok_or(Error::InvalidField {
        field: "CipherData",
        detail: FieldDetail::Missing,
    })?;
    let value = child_in(data, Ns::Xenc, "CipherValue").ok_or(Error::InvalidField {
        field: "CipherValue",
        detail: FieldDetail::Missing,
    })?;
    Ok(EncryptedValue {
        algorithm: req_attr(method, "Algorithm")?.to_owned(),
        cipher_value: b64("CipherValue", value.text().trim())?,
    })
}

fn parse_secret(e: &Elem<Ns>) -> Result<SecretValue, Error> {
    if let Some(plain) = child_in(e, Ns::Pskc, "PlainValue") {
        let bytes = b64("PlainValue", plain.text().trim())?;
        return Ok(SecretValue::Plain {
            value: KeyBytes::new(&bytes)?,
        });
    }
    let encrypted = child_in(e, Ns::Pskc, "EncryptedValue").ok_or(Error::InvalidField {
        field: "Secret",
        detail: FieldDetail::Missing,
    })?;
    let value_mac = child_in(e, Ns::Pskc, "ValueMAC")
        .map(|m| b64("ValueMAC", m.text().trim()))
        .transpose()?;
    if let Some(mac) = &value_mac
        && mac.len() != crate::model::mac_len()
    {
        return Err(Error::InvalidField {
            field: "ValueMAC",
            detail: FieldDetail::WrongLength {
                found: mac.len(),
                expected: crate::model::mac_len(),
            },
        });
    }
    Ok(SecretValue::Encrypted {
        encrypted: parse_xenc(encrypted)?,
        value_mac,
    })
}

fn u64_child(e: &Elem<Ns>, ns: Ns, name: &'static str) -> Result<Option<u64>, Error> {
    child_in(e, ns, name)
        .map(|c| {
            c.text().trim().parse().map_err(|_| Error::InvalidField {
                field: name,
                detail: FieldDetail::Malformed,
            })
        })
        .transpose()
}

fn text_child(e: &Elem<Ns>, ns: Ns, name: &'static str) -> Option<String> {
    child_in(e, ns, name).map(|c| c.text().to_owned())
}

fn parse_extensions(e: &Elem<Ns>) -> Extensions {
    Extensions {
        definition: e.attr("definition").map(str::to_owned),
        children: e
            .children
            .iter()
            .filter(|c| c.ns == Ns::Pskc)
            .map(|c| (c.name.to_owned(), c.text().to_owned()))
            .collect(),
    }
}

fn parse_algorithm_parameters(e: &Elem<Ns>) -> Result<Option<AlgorithmParameters>, Error> {
    let Some(child) = e.children.iter().find(|c| c.ns == Ns::Pskc) else {
        return Ok(None);
    };
    let value = match child.name.as_str() {
        "Suite" => AlgorithmParameters::Suite(child.text().to_owned()),
        "Extensions" => AlgorithmParameters::Extensions(parse_extensions(child)),
        "ChallengeFormat" | "ResponseFormat" => {
            let encoding = req_attr(child, "Encoding")?.to_owned();
            let check_digits = bool_attr(child, "CheckDigits")?.unwrap_or(false);
            if child.name == "ChallengeFormat" {
                AlgorithmParameters::ChallengeFormat {
                    encoding,
                    min: req_attr(child, "Min")?
                        .parse()
                        .map_err(|_| Error::InvalidField {
                            field: "Min",
                            detail: FieldDetail::Malformed,
                        })?,
                    max: req_attr(child, "Max")?
                        .parse()
                        .map_err(|_| Error::InvalidField {
                            field: "Max",
                            detail: FieldDetail::Malformed,
                        })?,
                    check_digits,
                }
            } else {
                AlgorithmParameters::ResponseFormat {
                    encoding,
                    length: req_attr(child, "Length")?.parse().map_err(|_| {
                        Error::InvalidField {
                            field: "Length",
                            detail: FieldDetail::Malformed,
                        }
                    })?,
                    check_digits,
                }
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}

fn parse_policy(e: &Elem<Ns>) -> Result<Policy, Error> {
    let pin_policy = child_in(e, Ns::Pskc, "PINPolicy")
        .map(|p| {
            Ok::<_, Error>(PinPolicy {
                pin_key_id: p.attr("PINKeyId").map(str::to_owned),
                pin_usage_mode: p.attr("PINUsageMode").map(str::to_owned),
                failed_attempts_allowed: u64_attr(p, "MaxFailedAttempts")?,
                min_length: u64_attr(p, "MinLength")?,
                pin_max_length: u64_attr(p, "MaxLength")?,
                pin_encoding: p.attr("PINEncoding").map(str::to_owned),
            })
        })
        .transpose()?;
    Ok(Policy {
        start_date: child_in(e, Ns::Pskc, "StartDate")
            .map(|d| parse_datetime(d.text().trim()))
            .transpose()?,
        expiry_date: child_in(e, Ns::Pskc, "ExpiryDate")
            .map(|d| parse_datetime(d.text().trim()))
            .transpose()?,
        pin_policy,
        key_usages: children_in(e, Ns::Pskc, "KeyUsage")
            .into_iter()
            .map(|u| u.text().to_owned())
            .collect(),
        number_of_transactions: u64_child(e, Ns::Pskc, "NumberOfTransactions")?,
    })
}

fn parse_key_data(e: &Elem<Ns>) -> Result<KeyData, Error> {
    let secret = e
        .child("Data")
        .and_then(|d| child_in(d, Ns::Pskc, "Secret"))
        .map(parse_secret)
        .transpose()?;
    Ok(KeyData {
        id: e.attr("id").map(str::to_owned),
        algorithm: e.attr("Algorithm").map(str::to_owned),
        issuer: text_child(e, Ns::Cpix, "Issuer"),
        algorithm_parameters: child_in(e, Ns::Cpix, "AlgorithmParameters")
            .map(parse_algorithm_parameters)
            .transpose()?
            .flatten(),
        key_profile_id: text_child(e, Ns::Cpix, "KeyProfileId"),
        key_reference: text_child(e, Ns::Cpix, "KeyReference"),
        friendly_name: text_child(e, Ns::Cpix, "FriendlyName"),
        secret,
        user_id: text_child(e, Ns::Cpix, "UserId"),
        policy: child_in(e, Ns::Cpix, "Policy")
            .map(parse_policy)
            .transpose()?,
        extensions: children_in(e, Ns::Cpix, "Extensions")
            .into_iter()
            .map(parse_extensions)
            .collect(),
    })
}

fn parse_content_key(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<ContentKey, Error> {
    Counter::admit("ContentKey", &mut count.keys, limits.max_keys)?;
    let kid = KeyId::try_from(req_attr(e, "kid")?)?;
    let explicit_iv = e.attr("explicitIV").map(explicit_iv).transpose()?;
    let (explicit_iv, explicit_iv_is_legacy_text) = match explicit_iv {
        Some((iv, legacy)) => (Some(iv), legacy),
        None => (None, false),
    };
    let depends_on_key = e.attr("dependsOnKey").map(KeyId::try_from).transpose()?;
    let common_encryption_scheme = e
        .attr("commonEncryptionScheme")
        .map(cenc_scheme_from_str)
        .transpose()?;
    if depends_on_key.is_some() && common_encryption_scheme.is_some() {
        return Err(Error::InvalidField {
            field: "commonEncryptionScheme",
            detail: FieldDetail::MutuallyExclusive {
                other: "dependsOnKey",
            },
        });
    }
    Ok(ContentKey {
        id: e.attr("id").map(str::to_owned),
        kid,
        explicit_iv,
        explicit_iv_is_legacy_text,
        depends_on_key,
        common_encryption_scheme,
        data: parse_key_data(e)?,
    })
}

fn parse_mac_method(m: &Elem<Ns>) -> Result<MacMethod, Error> {
    let algorithm = req_attr(m, "Algorithm")?.to_owned();
    let candidates: Vec<_> = m
        .children
        .iter()
        .filter(|c| c.name == "Key" || c.name == "MACKey" || c.name == "MACKeyReference")
        .collect();
    if candidates.len() != 1 {
        return Err(Error::InvalidField {
            field: "MACMethod",
            detail: FieldDetail::MutuallyExclusive {
                other: "MACKeyReference",
            },
        });
    }
    let key = candidates[0];
    match (key.ns, key.name.as_str()) {
        (Ns::Cpix, "Key") | (Ns::Pskc, "MACKey") => Ok(MacMethod::EncryptedKey {
            algorithm,
            element: if key.ns == Ns::Cpix {
                MacKeySource::Key
            } else {
                MacKeySource::MacKey
            },
            encrypted_key: parse_xenc(key)?,
        }),
        (Ns::Pskc, "MACKeyReference") => Ok(MacMethod::KeyReference {
            algorithm,
            reference: key.text().to_owned(),
        }),
        _ => Err(Error::InvalidField {
            field: "MACMethod",
            detail: FieldDetail::Malformed,
        }),
    }
}

fn parse_delivery_data(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<DeliveryData, Error> {
    Counter::admit("DeliveryData", &mut count.recipients, limits.max_recipients)?;
    let cert = e
        .child("DeliveryKey")
        .and_then(|k| child_in(k, Ns::Ds, "X509Data"))
        .and_then(|d| child_in(d, Ns::Ds, "X509Certificate"))
        .map(|c| b64("X509Certificate", c.text().trim()))
        .transpose()?
        .map(|der| X509Certificate::from_der(&der));
    let dk = e.child("DocumentKey").ok_or(Error::InvalidField {
        field: "DocumentKey",
        detail: FieldDetail::Missing,
    })?;
    let data = parse_key_data(dk)?;
    let Some(SecretValue::Encrypted { ref encrypted, .. }) = data.secret else {
        return Err(Error::InvalidField {
            field: "DocumentKey",
            detail: FieldDetail::Missing,
        });
    };
    let mac_method = match e.child("MACMethod") {
        Some(m) => Some(parse_mac_method(m)?),
        None => None,
    };
    Ok(DeliveryData {
        id: e.attr("id").map(str::to_owned),
        update_version: e.attr("updateVersion").map(str::to_owned),
        name: e.attr("name").map(str::to_owned),
        delivery_key: cert,
        document_key: encrypted.clone(),
        document_key_data: data,
        mac_method,
        description: e.child("Description").map(|c| c.text().to_owned()),
        sending_entity: e.child("SendingEntity").map(|c| c.text().to_owned()),
        sender_point_of_contact: e.child("SenderPointOfContact").map(|c| c.text().to_owned()),
        receiving_entity: e.child("ReceivingEntity").map(|c| c.text().to_owned()),
    })
}

fn parse_drm_system(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<DrmSystem, Error> {
    Counter::admit("DRMSystem", &mut count.drm_systems, limits.max_drm_systems)?;
    let mut hls = Vec::new();
    for child in e.children_named("HLSSignalingData") {
        let playlist = child
            .attr("playlist")
            .map(|v| match v {
                "master" => Ok(Playlist::Master),
                "media" => Ok(Playlist::Media),
                _ => Err(Error::InvalidField {
                    field: "playlist",
                    detail: FieldDetail::UnknownToken,
                }),
            })
            .transpose()?;
        if hls
            .iter()
            .any(|(p, _): &(Option<Playlist>, Vec<u8>)| *p == playlist)
        {
            return Err(Error::InvalidField {
                field: "playlist",
                detail: FieldDetail::MutuallyExclusive {
                    other: "HLSSignalingData",
                },
            });
        }
        hls.push((playlist, b64("HLSSignalingData", child.text().trim())?));
    }
    let binary = |field: &'static str| -> Result<Option<Vec<u8>>, Error> {
        e.child(field)
            .map(|c| b64(field, c.text().trim()))
            .transpose()
    };
    Ok(DrmSystem {
        id: e.attr("id").map(str::to_owned),
        update_version: e.attr("updateVersion").map(str::to_owned),
        system_id: KeyId::try_from(req_attr(e, "systemId")?)?,
        kid: KeyId::try_from(req_attr(e, "kid")?)?,
        name: e.attr("name").map(str::to_owned),
        pssh: binary("PSSH")?,
        content_protection_data: binary("ContentProtectionData")?,
        uri_ext_x_key: binary("URIExtXKey")?,
        hls_signaling_data: hls,
        smooth_streaming_protection_header_data: e
            .child("SmoothStreamingProtectionHeaderData")
            .map(|c| c.text().to_owned()),
        hds_signaling_data: binary("HDSSignalingData")?,
    })
}

fn parse_period(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<ContentKeyPeriod, Error> {
    Counter::admit("ContentKeyPeriod", &mut count.periods, limits.max_periods)?;
    let index = u64_attr(e, "index")?;
    let start = date_attr(e, "start")?;
    let end = date_attr(e, "end")?;
    if index.is_some() && (start.is_some() || end.is_some()) {
        return Err(Error::InvalidField {
            field: "index",
            detail: FieldDetail::MutuallyExclusive { other: "start/end" },
        });
    }
    Ok(ContentKeyPeriod {
        id: e.attr("id").map(str::to_owned),
        index,
        start,
        end,
    })
}

fn parse_rule(e: &Elem<Ns>, count: &mut Counter, limits: &Limits) -> Result<UsageRule, Error> {
    Counter::admit("ContentKeyUsageRule", &mut count.rules, limits.max_rules)?;
    let mut rule = UsageRule {
        id: e.attr("id").map(str::to_owned),
        kid: KeyId::try_from(req_attr(e, "kid")?)?,
        intended_track_type: e.attr("intendedTrackType").map(str::to_owned),
        key_period_filters: Vec::new(),
        label_filters: Vec::new(),
        video_filters: Vec::new(),
        audio_filters: Vec::new(),
        bitrate_filters: Vec::new(),
        unknown_filters: e
            .children
            .iter()
            .filter(|c| !(c.ns == Ns::Cpix && KNOWN_FILTERS.contains(&c.name.as_str())))
            .map(unknown_filter)
            .collect(),
    };
    for c in e.children_named("KeyPeriodFilter") {
        rule.key_period_filters.push(KeyPeriodFilter {
            period_id: req_attr(c, "periodId")?.to_owned(),
        });
    }
    for c in e.children_named("LabelFilter") {
        rule.label_filters.push(LabelFilter {
            label: req_attr(c, "label")?.to_owned(),
        });
    }
    for c in e.children_named("VideoFilter") {
        rule.video_filters.push(VideoFilter {
            min_pixels: u64_attr(c, "minPixels")?,
            max_pixels: u64_attr(c, "maxPixels")?,
            hdr: bool_attr(c, "hdr")?,
            wcg: bool_attr(c, "wcg")?,
            min_fps: u64_attr(c, "minFps")?,
            max_fps: u64_attr(c, "maxFps")?,
        });
    }
    for c in e.children_named("AudioFilter") {
        rule.audio_filters.push(AudioFilter {
            min_channels: u64_attr(c, "minChannels")?,
            max_channels: u64_attr(c, "maxChannels")?,
        });
    }
    for c in e.children_named("BitrateFilter") {
        rule.bitrate_filters.push(BitrateFilter {
            min_bitrate: u64_attr(c, "minBitrate")?,
            max_bitrate: u64_attr(c, "maxBitrate")?,
        });
    }
    Ok(rule)
}

/// §5.2.13.1: an unrecognised filter is kept whole, whatever its namespace.
fn unknown_filter(e: &Elem<Ns>) -> UnknownFilter {
    let mut filter = UnknownFilter::new(e.ns.uri_or(e.ns_uri.as_ref()), e.name.clone());
    for a in &e.attrs {
        filter.push_attribute(UnknownFilterAttr::new(
            a.ns.uri_or(a.ns_uri.as_ref()),
            a.name.clone(),
            a.value.clone(),
        ));
    }
    for c in &e.children {
        filter.push_child(unknown_filter(c));
    }
    if e.children.is_empty() || !e.text.trim().is_empty() {
        filter.set_text(e.text.clone());
    }
    filter
}

fn parse_history(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<UpdateHistoryItem, Error> {
    Counter::admit(
        "UpdateHistoryItem",
        &mut count.history,
        limits.max_update_history,
    )?;
    let update_version = u64_attr(e, "updateVersion")?.ok_or(Error::InvalidField {
        field: "updateVersion",
        detail: FieldDetail::Missing,
    })?;
    let date = date_attr(e, "date")?.ok_or(Error::InvalidField {
        field: "date",
        detail: FieldDetail::Missing,
    })?;
    Ok(UpdateHistoryItem {
        id: e.attr("id").map(str::to_owned),
        update_version,
        index: req_attr(e, "index")?.to_owned(),
        source: req_attr(e, "source")?.to_owned(),
        date,
    })
}

fn parse_signature(
    e: &Elem<Ns>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<SignatureInfo, Error> {
    Counter::admit("Signature", &mut count.signatures, limits.max_signatures)?;
    let reference_uris = child_in(e, Ns::Ds, "SignedInfo")
        .into_iter()
        .flat_map(|info| children_in(info, Ns::Ds, "Reference"))
        .map(|r| r.attr("URI").unwrap_or("").to_owned())
        .collect();
    Ok(SignatureInfo {
        id: e.attr("Id").map(str::to_owned),
        reference_uris,
    })
}

fn each_child<F, T>(
    root: &Elem<Ns>,
    list: &str,
    item: &str,
    f: F,
    out: &mut Vec<T>,
    count: &mut Counter,
    limits: &Limits,
) -> Result<ListMeta, Error>
where
    F: Fn(&Elem<Ns>, &mut Counter, &Limits) -> Result<T, Error>,
{
    let Some(container) = root.child(list) else {
        return Ok(ListMeta::default());
    };
    for e in container.children_named(item) {
        out.push(f(e, count, limits)?);
    }
    Ok(ListMeta {
        id: container.attr("id").map(str::to_owned),
        update_version: container.attr("updateVersion").map(str::to_owned),
    })
}

fn from_tree(root: &Elem<Ns>, limits: &Limits) -> Result<CpixDocument, Error> {
    let mut count = Counter::new();
    let mut doc = CpixDocument::new();
    doc.id = root.attr("id").map(str::to_owned);
    doc.content_id = root.attr("contentId").map(str::to_owned);
    doc.name = root.attr("name").map(str::to_owned);
    doc.version = root.attr("version").map(str::to_owned);
    doc.delivery_data_meta = each_child(
        root,
        "DeliveryDataList",
        "DeliveryData",
        parse_delivery_data,
        &mut doc.delivery_data,
        &mut count,
        limits,
    )?;
    doc.content_keys_meta = each_child(
        root,
        "ContentKeyList",
        "ContentKey",
        parse_content_key,
        &mut doc.content_keys,
        &mut count,
        limits,
    )?;
    doc.drm_systems_meta = each_child(
        root,
        "DRMSystemList",
        "DRMSystem",
        parse_drm_system,
        &mut doc.drm_systems,
        &mut count,
        limits,
    )?;
    doc.content_key_periods_meta = each_child(
        root,
        "ContentKeyPeriodList",
        "ContentKeyPeriod",
        parse_period,
        &mut doc.content_key_periods,
        &mut count,
        limits,
    )?;
    doc.usage_rules_meta = each_child(
        root,
        "ContentKeyUsageRuleList",
        "ContentKeyUsageRule",
        parse_rule,
        &mut doc.usage_rules,
        &mut count,
        limits,
    )?;
    if let Some(list) = root.child("UpdateHistoryItemList") {
        doc.update_history_meta = ListMeta {
            id: list.attr("id").map(str::to_owned),
            update_version: list.attr("updateVersion").map(str::to_owned),
        };
        for e in list.children_named("UpdateHistoryItem") {
            doc.update_history
                .push(parse_history(e, &mut count, limits)?);
        }
    }
    for e in children_in(root, Ns::Ds, "Signature") {
        doc.signatures.push(parse_signature(e, &mut count, limits)?);
    }
    Ok(doc)
}

/// Transcode a UTF-16 BOM-prefixed document to UTF-8; other inputs pass
/// through verbatim (including a UTF-8 BOM, which the XML reader strips).
fn transcode(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    if bytes.starts_with(&UTF16LE_BOM) || bytes.starts_with(&UTF16BE_BOM) {
        let little = bytes.starts_with(&UTF16LE_BOM);
        let rest = &bytes[UTF16LE_BOM.len()..];
        if !rest.len().is_multiple_of(2) {
            return Err(Error::InvalidUtf16 {
                offset: rest.len() / 2,
            });
        }
        let units = rest.chunks_exact(2).map(|p| {
            if little {
                u16::from_le_bytes([p[0], p[1]])
            } else {
                u16::from_be_bytes([p[0], p[1]])
            }
        });
        let mut out = String::new();
        for (i, unit) in core::char::decode_utf16(units).enumerate() {
            let c = unit.map_err(|_| Error::InvalidUtf16 { offset: i })?;
            out.push(c);
        }
        return Ok(out.into_bytes());
    }
    Ok(bytes.to_vec())
}

/// Parse CPIX bytes with the caller's limits.
///
/// # Errors
/// [`Error::InvalidUtf16`], [`Error::Xml`], [`Error::Limit`] or a typed field
/// error for an invalid value.
pub fn parse(bytes: &[u8], limits: &Limits) -> Result<CpixDocument, Error> {
    let utf8 = transcode(bytes)?;
    let root = read_tree::<Ns>(&utf8, ROOT, &limits.xml)?;
    from_tree(&root, limits)
}

/// Parse CPIX text with the caller's limits.
///
/// # Errors
/// The same errors as [`parse`], except UTF-16 transcoding is not applicable.
pub fn parse_str(xml: &str, limits: &Limits) -> Result<CpixDocument, Error> {
    parse(xml.as_bytes(), limits)
}

impl ParseWith<'_> for CpixDocument {
    type Limits = Limits;
    type Error = Error;

    fn parse_with(bytes: &[u8], limits: &Self::Limits) -> Result<Self, Error> {
        parse(bytes, limits)
    }
}
