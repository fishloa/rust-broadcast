//! Render the typed CPIX model as canonical XML (§5.2, §6.1).
//!
//! Namespace prefixes are fixed (`cpix` default, `pskc`, `enc`, `ds`), attributes
//! are emitted in schema order, and `ds:Signature` is never emitted.

use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};

use crate::error::{Error, WriteKind};
use crate::model::*;
use crate::parse::{NS_CPIX, NS_DS, NS_PSKC, NS_XENC};

const DECL_ENCODING: &str = "UTF-8";
const VERSION_1: &str = "1.0";
const XML_INDENT: usize = 2;
const ROOT: &str = "CPIX";

type W = Writer<Vec<u8>>;

fn io(_e: std::io::Error) -> Error {
    Error::Write {
        what: "XML event",
        kind: WriteKind::Io,
    }
}

fn start(name: &str) -> BytesStart<'static> {
    BytesStart::new(name.to_owned())
}

fn push_attr(e: &mut BytesStart<'_>, name: &str, value: &str) {
    e.push_attribute((name, value));
}

fn push_opt(e: &mut BytesStart<'_>, name: &str, value: Option<&str>) {
    if let Some(v) = value {
        push_attr(e, name, v);
    }
}

fn push_u64(e: &mut BytesStart<'_>, name: &str, value: Option<u64>) {
    if let Some(v) = value {
        let text = v.to_string();
        push_attr(e, name, &text);
    }
}

fn push_bool(e: &mut BytesStart<'_>, name: &str, value: Option<bool>) {
    if let Some(v) = value {
        push_attr(e, name, if v { "true" } else { "false" });
    }
}

fn empty(w: &mut W, e: BytesStart<'_>) -> Result<(), Error> {
    w.write_event(Event::Empty(e)).map_err(io)
}

fn cpix_text(w: &mut W, name: &str, value: &str) -> Result<(), Error> {
    w.write_event(Event::Start(start(name))).map_err(io)?;
    w.write_event(Event::Text(BytesText::new(value)))
        .map_err(io)?;
    w.write_event(Event::End(BytesEnd::new(name))).map_err(io)
}

fn b64_text(w: &mut W, name: &str, prefix: Option<&str>, value: &[u8]) -> Result<(), Error> {
    let encoded = broadcast_common::base64::base64_encode(value);
    let tag = match prefix {
        Some(p) => format!("{p}:{name}"),
        None => name.to_owned(),
    };
    w.write_event(Event::Start(start(&tag))).map_err(io)?;
    w.write_event(Event::Text(BytesText::new(&encoded)))
        .map_err(io)?;
    w.write_event(Event::End(BytesEnd::new(&tag))).map_err(io)
}

fn write_list(w: &mut W, name: &str, meta: &ListMeta) -> Result<(), Error> {
    let mut e = start(name);
    push_opt(&mut e, "id", meta.id.as_deref());
    push_opt(&mut e, "updateVersion", meta.update_version.as_deref());
    w.write_event(Event::Start(e)).map_err(io)
}

fn end_list(w: &mut W, name: &str) -> Result<(), Error> {
    w.write_event(Event::End(BytesEnd::new(name))).map_err(io)
}

fn write_xenc(w: &mut W, value: &EncryptedValue) -> Result<(), Error> {
    let mut method = start("enc:EncryptionMethod");
    push_attr(&mut method, "Algorithm", &value.algorithm);
    empty(w, method)?;
    w.write_event(Event::Start(start("enc:CipherData")))
        .map_err(io)?;
    b64_text(w, "CipherValue", Some("enc"), &value.cipher_value)?;
    w.write_event(Event::End(BytesEnd::new("enc:CipherData")))
        .map_err(io)
}

fn write_secret(w: &mut W, secret: &SecretValue) -> Result<(), Error> {
    w.write_event(Event::Start(start("pskc:Secret")))
        .map_err(io)?;
    match secret {
        SecretValue::Plain { value } => {
            b64_text(w, "PlainValue", Some("pskc"), value.as_bytes())?;
        }
        SecretValue::Encrypted {
            encrypted,
            value_mac,
        } => {
            w.write_event(Event::Start(start("pskc:EncryptedValue")))
                .map_err(io)?;
            write_xenc(w, encrypted)?;
            w.write_event(Event::End(BytesEnd::new("pskc:EncryptedValue")))
                .map_err(io)?;
            if let Some(mac) = value_mac {
                b64_text(w, "ValueMAC", Some("pskc"), mac)?;
            }
        }
    }
    w.write_event(Event::End(BytesEnd::new("pskc:Secret")))
        .map_err(io)
}

fn write_extensions(w: &mut W, e: &Extensions) -> Result<(), Error> {
    let mut start_tag = start("Extensions");
    push_opt(&mut start_tag, "definition", e.definition.as_deref());
    w.write_event(Event::Start(start_tag)).map_err(io)?;
    for (name, value) in &e.children {
        cpix_text(w, &format!("pskc:{name}"), value)?;
    }
    w.write_event(Event::End(BytesEnd::new("Extensions")))
        .map_err(io)
}

fn write_key_data(w: &mut W, data: &KeyData) -> Result<(), Error> {
    if let Some(v) = &data.issuer {
        cpix_text(w, "Issuer", v)?;
    }
    if let Some(params) = &data.algorithm_parameters {
        w.write_event(Event::Start(start("AlgorithmParameters")))
            .map_err(io)?;
        match params {
            AlgorithmParameters::Suite(v) => cpix_text(w, "pskc:Suite", v)?,
            AlgorithmParameters::ChallengeFormat {
                encoding,
                min,
                max,
                check_digits,
            } => {
                let mut e = start("pskc:ChallengeFormat");
                push_attr(&mut e, "Encoding", encoding);
                push_attr(&mut e, "Min", &min.to_string());
                push_attr(&mut e, "Max", &max.to_string());
                if *check_digits {
                    push_attr(&mut e, "CheckDigits", "true");
                }
                empty(w, e)?;
            }
            AlgorithmParameters::ResponseFormat {
                encoding,
                length,
                check_digits,
            } => {
                let mut e = start("pskc:ResponseFormat");
                push_attr(&mut e, "Encoding", encoding);
                push_attr(&mut e, "Length", &length.to_string());
                if *check_digits {
                    push_attr(&mut e, "CheckDigits", "true");
                }
                empty(w, e)?;
            }
            AlgorithmParameters::Extensions(e) => write_extensions(w, e)?,
        }
        w.write_event(Event::End(BytesEnd::new("AlgorithmParameters")))
            .map_err(io)?;
    }
    if let Some(v) = &data.key_profile_id {
        cpix_text(w, "KeyProfileId", v)?;
    }
    if let Some(v) = &data.key_reference {
        cpix_text(w, "KeyReference", v)?;
    }
    if let Some(v) = &data.friendly_name {
        cpix_text(w, "FriendlyName", v)?;
    }
    if let Some(secret) = &data.secret {
        w.write_event(Event::Start(start("Data"))).map_err(io)?;
        write_secret(w, secret)?;
        w.write_event(Event::End(BytesEnd::new("Data")))
            .map_err(io)?;
    }
    if let Some(v) = &data.user_id {
        cpix_text(w, "UserId", v)?;
    }
    if let Some(policy) = &data.policy {
        w.write_event(Event::Start(start("Policy"))).map_err(io)?;
        if let Some(d) = &policy.start_date {
            cpix_text(w, "pskc:StartDate", &d.lexical)?;
        }
        if let Some(d) = &policy.expiry_date {
            cpix_text(w, "pskc:ExpiryDate", &d.lexical)?;
        }
        if let Some(pin) = &policy.pin_policy {
            let mut e = start("pskc:PINPolicy");
            push_opt(&mut e, "PINKeyId", pin.pin_key_id.as_deref());
            push_opt(&mut e, "PINUsageMode", pin.pin_usage_mode.as_deref());
            push_u64(&mut e, "MaxFailedAttempts", pin.failed_attempts_allowed);
            push_u64(&mut e, "MinLength", pin.min_length);
            push_u64(&mut e, "MaxLength", pin.pin_max_length);
            push_opt(&mut e, "PINEncoding", pin.pin_encoding.as_deref());
            empty(w, e)?;
        }
        for usage in &policy.key_usages {
            cpix_text(w, "pskc:KeyUsage", usage)?;
        }
        if let Some(n) = policy.number_of_transactions {
            cpix_text(w, "pskc:NumberOfTransactions", &n.to_string())?;
        }
        w.write_event(Event::End(BytesEnd::new("Policy")))
            .map_err(io)?;
    }
    for e in &data.extensions {
        write_extensions(w, e)?;
    }
    Ok(())
}

fn write_content_key(w: &mut W, key: &ContentKey) -> Result<(), Error> {
    let mut e = start("ContentKey");
    push_opt(&mut e, "id", key.id.as_deref());
    push_opt(&mut e, "Algorithm", key.data.algorithm.as_deref());
    push_attr(&mut e, "kid", &key.kid.to_string());
    if let Some(iv) = &key.explicit_iv {
        push_attr(
            &mut e,
            "explicitIV",
            &explicit_iv_text(iv, key.explicit_iv_is_legacy_text),
        );
    }
    if let Some(k) = &key.depends_on_key {
        push_attr(&mut e, "dependsOnKey", &k.to_string());
    }
    if let Some(s) = &key.common_encryption_scheme {
        push_attr(&mut e, "commonEncryptionScheme", s.name());
    }
    w.write_event(Event::Start(e)).map_err(io)?;
    write_key_data(w, &key.data)?;
    w.write_event(Event::End(BytesEnd::new("ContentKey")))
        .map_err(io)
}

fn write_delivery_data(w: &mut W, d: &DeliveryData) -> Result<(), Error> {
    let mut e = start("DeliveryData");
    push_opt(&mut e, "id", d.id.as_deref());
    push_opt(&mut e, "updateVersion", d.update_version.as_deref());
    push_opt(&mut e, "name", d.name.as_deref());
    w.write_event(Event::Start(e)).map_err(io)?;
    w.write_event(Event::Start(start("DeliveryKey")))
        .map_err(io)?;
    if let Some(cert) = &d.delivery_key {
        w.write_event(Event::Start(start("ds:X509Data")))
            .map_err(io)?;
        b64_text(w, "X509Certificate", Some("ds"), cert.as_der())?;
        w.write_event(Event::End(BytesEnd::new("ds:X509Data")))
            .map_err(io)?;
    }
    w.write_event(Event::End(BytesEnd::new("DeliveryKey")))
        .map_err(io)?;
    let mut dk = start("DocumentKey");
    push_opt(&mut dk, "id", d.document_key_data.id.as_deref());
    push_opt(
        &mut dk,
        "Algorithm",
        d.document_key_data
            .algorithm
            .as_deref()
            .or(Some(&d.document_key.algorithm)),
    );
    w.write_event(Event::Start(dk)).map_err(io)?;
    let mut key_data = d.document_key_data.clone();
    key_data.secret = Some(SecretValue::Encrypted {
        encrypted: d.document_key.clone(),
        value_mac: None,
    });
    write_key_data(w, &key_data)?;
    w.write_event(Event::End(BytesEnd::new("DocumentKey")))
        .map_err(io)?;
    if let Some(mac) = &d.mac_method {
        let mut m = start("MACMethod");
        let algorithm = match mac {
            MacMethod::EncryptedKey { algorithm, .. }
            | MacMethod::KeyReference { algorithm, .. } => algorithm,
        };
        push_attr(&mut m, "Algorithm", algorithm);
        w.write_event(Event::Start(m)).map_err(io)?;
        match mac {
            MacMethod::EncryptedKey {
                element,
                encrypted_key,
                ..
            } => {
                let tag = match element {
                    MacKeySource::Key => "Key",
                    MacKeySource::MacKey => "pskc:MACKey",
                };
                w.write_event(Event::Start(start(tag))).map_err(io)?;
                write_xenc(w, encrypted_key)?;
                w.write_event(Event::End(BytesEnd::new(tag))).map_err(io)?;
            }
            MacMethod::KeyReference { reference, .. } => {
                cpix_text(w, "pskc:MACKeyReference", reference)?;
            }
        }
        w.write_event(Event::End(BytesEnd::new("MACMethod")))
            .map_err(io)?;
    }
    for (name, value) in [
        ("Description", d.description.as_deref()),
        ("SendingEntity", d.sending_entity.as_deref()),
        ("SenderPointOfContact", d.sender_point_of_contact.as_deref()),
        ("ReceivingEntity", d.receiving_entity.as_deref()),
    ] {
        if let Some(value) = value {
            cpix_text(w, name, value)?;
        }
    }
    w.write_event(Event::End(BytesEnd::new("DeliveryData")))
        .map_err(io)
}

fn write_drm_system(w: &mut W, d: &DrmSystem) -> Result<(), Error> {
    let mut e = start("DRMSystem");
    push_opt(&mut e, "id", d.id.as_deref());
    push_opt(&mut e, "updateVersion", d.update_version.as_deref());
    push_attr(&mut e, "systemId", &d.system_id.to_string());
    push_attr(&mut e, "kid", &d.kid.to_string());
    push_opt(&mut e, "name", d.name.as_deref());
    w.write_event(Event::Start(e)).map_err(io)?;
    if let Some(v) = &d.pssh {
        b64_text(w, "PSSH", None, v)?;
    }
    if let Some(v) = &d.content_protection_data {
        b64_text(w, "ContentProtectionData", None, v)?;
    }
    if let Some(v) = &d.uri_ext_x_key {
        b64_text(w, "URIExtXKey", None, v)?;
    }
    for (playlist, value) in &d.hls_signaling_data {
        let mut h = start("HLSSignalingData");
        if let Some(p) = playlist {
            push_attr(&mut h, "playlist", p.name());
        }
        w.write_event(Event::Start(h)).map_err(io)?;
        w.write_event(Event::Text(BytesText::new(
            &broadcast_common::base64::base64_encode(value),
        )))
        .map_err(io)?;
        w.write_event(Event::End(BytesEnd::new("HLSSignalingData")))
            .map_err(io)?;
    }
    if let Some(v) = &d.smooth_streaming_protection_header_data {
        cpix_text(w, "SmoothStreamingProtectionHeaderData", v)?;
    }
    if let Some(v) = &d.hds_signaling_data {
        b64_text(w, "HDSSignalingData", None, v)?;
    }
    w.write_event(Event::End(BytesEnd::new("DRMSystem")))
        .map_err(io)
}

fn write_period(w: &mut W, p: &ContentKeyPeriod) -> Result<(), Error> {
    let mut e = start("ContentKeyPeriod");
    push_opt(&mut e, "id", p.id.as_deref());
    push_u64(&mut e, "index", p.index);
    if let Some(d) = &p.start {
        push_attr(&mut e, "start", &d.lexical);
    }
    if let Some(d) = &p.end {
        push_attr(&mut e, "end", &d.lexical);
    }
    empty(w, e)
}

fn write_rule(w: &mut W, r: &UsageRule) -> Result<(), Error> {
    let mut e = start("ContentKeyUsageRule");
    push_opt(&mut e, "id", r.id.as_deref());
    push_attr(&mut e, "kid", &r.kid.to_string());
    push_opt(
        &mut e,
        "intendedTrackType",
        r.intended_track_type.as_deref(),
    );
    w.write_event(Event::Start(e)).map_err(io)?;
    for f in &r.key_period_filters {
        let mut x = start("KeyPeriodFilter");
        push_attr(&mut x, "periodId", &f.period_id);
        empty(w, x)?;
    }
    for f in &r.label_filters {
        let mut x = start("LabelFilter");
        push_attr(&mut x, "label", &f.label);
        empty(w, x)?;
    }
    for f in &r.video_filters {
        let mut x = start("VideoFilter");
        push_u64(&mut x, "minPixels", f.min_pixels);
        push_u64(&mut x, "maxPixels", f.max_pixels);
        push_bool(&mut x, "hdr", f.hdr);
        push_bool(&mut x, "wcg", f.wcg);
        push_u64(&mut x, "minFps", f.min_fps);
        push_u64(&mut x, "maxFps", f.max_fps);
        empty(w, x)?;
    }
    for f in &r.audio_filters {
        let mut x = start("AudioFilter");
        push_u64(&mut x, "minChannels", f.min_channels);
        push_u64(&mut x, "maxChannels", f.max_channels);
        empty(w, x)?;
    }
    for f in &r.bitrate_filters {
        let mut x = start("BitrateFilter");
        push_u64(&mut x, "minBitrate", f.min_bitrate);
        push_u64(&mut x, "maxBitrate", f.max_bitrate);
        empty(w, x)?;
    }
    for f in &r.unknown_filters {
        write_unknown_filter(w, f)?;
    }
    w.write_event(Event::End(BytesEnd::new("ContentKeyUsageRule")))
        .map_err(io)
}

/// Bound to its URI by definition (Namespaces in XML 1.0 §3); never declared.
const NS_XML: &str = "http://www.w3.org/XML/1998/namespace";
const XML_PREFIX: &str = "xml";
const FILTER_PREFIX: &str = "uf";

fn collect_uris(filter: &UnknownFilter, uris: &mut Vec<String>) {
    let mut add = |uri: Option<&str>| {
        if let Some(uri) = uri
            && uri != NS_XML
            && !uris.iter().any(|u| u == uri)
        {
            uris.push(uri.to_owned());
        }
    };
    add(filter.namespace_uri());
    for attr in filter.attributes() {
        add(attr.namespace_uri());
    }
    for child in filter.children() {
        collect_uris(child, uris);
    }
}

fn qualified(uris: &[String], uri: Option<&str>, local: &str) -> String {
    match uri {
        None => local.to_owned(),
        Some(NS_XML) => format!("{XML_PREFIX}:{local}"),
        Some(uri) => {
            let i = uris.iter().position(|u| u == uri).unwrap_or(0);
            format!("{FILTER_PREFIX}{i}:{local}")
        }
    }
}

/// `in_default_cpix` is whether the CPIX default namespace is still in scope,
/// so an element in no namespace must undeclare it.
fn write_unknown_filter_node<X: std::io::Write>(
    w: &mut Writer<X>,
    filter: &UnknownFilter,
    uris: &[String],
    declarations: bool,
    in_default_cpix: bool,
) -> Result<(), Error> {
    let tag_name = qualified(uris, filter.namespace_uri(), filter.local_name());
    let mut e = start(&tag_name);
    let undeclare = in_default_cpix && filter.namespace_uri().is_none();
    if undeclare {
        push_attr(&mut e, "xmlns", "");
    }
    if declarations {
        for (i, uri) in uris.iter().enumerate() {
            push_attr(&mut e, &format!("xmlns:{FILTER_PREFIX}{i}"), uri);
        }
    }
    for attr in filter.attributes() {
        let name = qualified(uris, attr.namespace_uri(), attr.local_name());
        push_attr(&mut e, &name, attr.value());
    }
    if filter.children().is_empty() && filter.text().is_empty() {
        return w.write_event(Event::Empty(e)).map_err(io);
    }
    w.write_event(Event::Start(e)).map_err(io)?;
    if !filter.text().is_empty() {
        w.write_event(Event::Text(BytesText::new(filter.text())))
            .map_err(io)?;
    }
    for child in filter.children() {
        write_unknown_filter_node(w, child, uris, false, in_default_cpix && !undeclare)?;
    }
    w.write_event(Event::End(BytesEnd::new(tag_name)))
        .map_err(io)
}

/// The filter's content is written without indentation: inserted layout
/// whitespace would become part of its character data.
fn write_unknown_filter(w: &mut W, filter: &UnknownFilter) -> Result<(), Error> {
    let mut uris = Vec::new();
    collect_uris(filter, &mut uris);
    w.write_indent().map_err(io)?;
    write_unknown_filter_node(&mut Writer::new(w.get_mut()), filter, &uris, true, true)
}

fn write_history(w: &mut W, h: &UpdateHistoryItem) -> Result<(), Error> {
    let mut e = start("UpdateHistoryItem");
    push_opt(&mut e, "id", h.id.as_deref());
    push_attr(&mut e, "updateVersion", &h.update_version.to_string());
    push_attr(&mut e, "index", &h.index);
    push_attr(&mut e, "source", &h.source);
    push_attr(&mut e, "date", &h.date.lexical);
    empty(w, e)
}

pub(crate) fn write_document(doc: &CpixDocument) -> Result<Vec<u8>, Error> {
    let mut w = Writer::new_with_indent(Vec::new(), b' ', XML_INDENT);
    w.write_event(Event::Decl(BytesDecl::new(
        VERSION_1,
        Some(DECL_ENCODING),
        None,
    )))
    .map_err(io)?;
    let mut root = start(ROOT);
    push_attr(&mut root, "xmlns", NS_CPIX);
    push_attr(&mut root, "xmlns:cpix", NS_CPIX);
    push_attr(&mut root, "xmlns:pskc", NS_PSKC);
    push_attr(&mut root, "xmlns:enc", NS_XENC);
    push_attr(&mut root, "xmlns:ds", NS_DS);
    push_opt(&mut root, "id", doc.id());
    push_opt(&mut root, "contentId", doc.content_id());
    push_opt(&mut root, "name", doc.name());
    push_opt(&mut root, "version", doc.version());
    w.write_event(Event::Start(root)).map_err(io)?;
    if !doc.delivery_data().is_empty() {
        write_list(&mut w, "DeliveryDataList", doc.delivery_data_list_meta())?;
        for d in doc.delivery_data() {
            write_delivery_data(&mut w, d)?;
        }
        end_list(&mut w, "DeliveryDataList")?;
    }
    if !doc.content_keys().is_empty() {
        write_list(&mut w, "ContentKeyList", doc.content_key_list_meta())?;
        for k in doc.content_keys() {
            write_content_key(&mut w, k)?;
        }
        end_list(&mut w, "ContentKeyList")?;
    }
    if !doc.drm_systems().is_empty() {
        write_list(&mut w, "DRMSystemList", doc.drm_system_list_meta())?;
        for d in doc.drm_systems() {
            write_drm_system(&mut w, d)?;
        }
        end_list(&mut w, "DRMSystemList")?;
    }
    if !doc.content_key_periods().is_empty() {
        write_list(
            &mut w,
            "ContentKeyPeriodList",
            doc.content_key_period_list_meta(),
        )?;
        for p in doc.content_key_periods() {
            write_period(&mut w, p)?;
        }
        end_list(&mut w, "ContentKeyPeriodList")?;
    }
    if !doc.usage_rules().is_empty() {
        write_list(
            &mut w,
            "ContentKeyUsageRuleList",
            doc.content_key_usage_rule_list_meta(),
        )?;
        for r in doc.usage_rules() {
            write_rule(&mut w, r)?;
        }
        end_list(&mut w, "ContentKeyUsageRuleList")?;
    }
    if !doc.update_history().is_empty() {
        write_list(
            &mut w,
            "UpdateHistoryItemList",
            doc.update_history_item_list_meta(),
        )?;
        for h in doc.update_history() {
            write_history(&mut w, h)?;
        }
        end_list(&mut w, "UpdateHistoryItemList")?;
    }
    w.write_event(Event::End(BytesEnd::new(ROOT))).map_err(io)?;
    Ok(w.into_inner())
}
