//! What a DTLS peer's plaintext handshake flight says before `rtc-dtls` reads
//! it: how long its messages are (issue #5226), and the public-key curve of its
//! certificate, so a curve `rtc-dtls` cannot verify is reported by name (issue
//! #4610).
//!
//! `rtc-dtls` tells P-256 from P-384 by key length alone and checks any other
//! ECDSA signature as P-256, so a peer whose certificate is on secp224r1 (a
//! GnuTLS-built publisher) fails as a key-signature mismatch. Only an
//! unfragmented Certificate handshake message in an epoch-0 record is read; a
//! certificate split over several datagrams is left to the library.
//!
//! DTLS 1.2 record and handshake framing: RFC 6347 §4.1 and §4.2.2; the
//! Certificate message body: RFC 5246 §7.4.2.

use broadcast_core::wire::Reader;
use x509_parser::parse_x509_certificate;

const CONTENT_TYPE_HANDSHAKE: u8 = 22;
const HANDSHAKE_TYPE_CERTIFICATE: u8 = 11;
const PROTOCOL_VERSION_LEN: usize = 2;
const SEQUENCE_NUMBER_LEN: usize = 6;
const INITIAL_EPOCH: u16 = 0;
const HANDSHAKE_MESSAGE_SEQ_LEN: usize = 2;

const OID_EC_PUBLIC_KEY: &str = "1.2.840.10045.2.1";
const OID_SECP256R1: &str = "1.2.840.10045.3.1.7";
const OID_SECP384R1: &str = "1.3.132.0.34";

const NAMED_CURVES: &[(&str, &str)] = &[
    ("1.3.132.0.33", "secp224r1"),
    ("1.3.132.0.10", "secp256k1"),
    ("1.3.132.0.35", "secp521r1"),
    ("1.3.132.0.1", "sect163k1"),
    ("1.2.840.10045.3.1.1", "secp192r1"),
    ("1.3.36.3.3.2.8.1.1.7", "brainpoolP256r1"),
    ("1.3.36.3.3.2.8.1.1.11", "brainpoolP384r1"),
    ("1.3.36.3.3.2.8.1.1.13", "brainpoolP512r1"),
];

struct Fragment<'a> {
    msg_type: u8,
    length: u32,
    offset: u32,
    body: &'a [u8],
}

/// The bodies of the epoch-0 handshake records of `datagram`, up to the first malformed record.
fn handshake_records(datagram: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut records = Reader::new(datagram);
    core::iter::from_fn(move || {
        while records.remaining() > 0 {
            let content_type = records.u8("record content type").ok()?;
            records.skip(PROTOCOL_VERSION_LEN, "record version").ok()?;
            let epoch = records.u16("record epoch").ok()?;
            records
                .skip(SEQUENCE_NUMBER_LEN, "record sequence number")
                .ok()?;
            let length = usize::from(records.u16("record length").ok()?);
            let body = records.bytes(length, "record body").ok()?;
            if content_type == CONTENT_TYPE_HANDSHAKE && epoch == INITIAL_EPOCH {
                return Some(body);
            }
        }
        None
    })
}

/// The handshake fragments of one record, up to the first malformed one.
fn fragments(record: &[u8]) -> impl Iterator<Item = Fragment<'_>> {
    let mut messages = Reader::new(record);
    core::iter::from_fn(move || {
        let msg_type = messages.u8("handshake type").ok()?;
        let length = messages.u24("handshake length").ok()?;
        messages
            .skip(HANDSHAKE_MESSAGE_SEQ_LEN, "handshake message_seq")
            .ok()?;
        let offset = messages.u24("handshake fragment offset").ok()?;
        let fragment_length = messages.u24("handshake fragment length").ok()?;
        let body = messages
            .bytes(usize::try_from(fragment_length).ok()?, "handshake body")
            .ok()?;
        Some(Fragment {
            msg_type,
            length,
            offset,
            body,
        })
    })
}

/// The length of the longest handshake message a plaintext fragment in `datagram` belongs to.
pub(crate) fn longest_message_in_datagram(datagram: &[u8]) -> usize {
    handshake_records(datagram)
        .flat_map(fragments)
        .filter_map(|fragment| usize::try_from(fragment.length).ok())
        .max()
        .unwrap_or_default()
}

pub(crate) fn unsupported_curve_in_datagram(datagram: &[u8]) -> Option<String> {
    handshake_records(datagram)
        .flat_map(fragments)
        .filter(|fragment| {
            fragment.msg_type == HANDSHAKE_TYPE_CERTIFICATE
                && fragment.offset == 0
                && usize::try_from(fragment.length) == Ok(fragment.body.len())
        })
        .find_map(|fragment| unsupported_curve_in_certificate_body(fragment.body))
}

fn unsupported_curve_in_certificate_body(body: &[u8]) -> Option<String> {
    let mut reader = Reader::new(body);
    let list_len = usize::try_from(reader.u24("certificate_list length").ok()?).ok()?;
    let mut list = Reader::new(reader.bytes(list_len, "certificate_list").ok()?);
    let leaf_len = usize::try_from(list.u24("certificate length").ok()?).ok()?;
    let leaf = list.bytes(leaf_len, "leaf certificate").ok()?;
    unsupported_curve(leaf)
}

pub(crate) fn unsupported_curve(certificate_der: &[u8]) -> Option<String> {
    let (_, certificate) = parse_x509_certificate(certificate_der).ok()?;
    let spki = &certificate.tbs_certificate.subject_pki;
    if spki.algorithm.algorithm.to_id_string() != OID_EC_PUBLIC_KEY {
        return None;
    }
    let dotted = spki
        .algorithm
        .parameters
        .as_ref()?
        .as_oid()
        .ok()?
        .to_id_string();
    if dotted == OID_SECP256R1 || dotted == OID_SECP384R1 {
        return None;
    }
    let name = NAMED_CURVES
        .iter()
        .find(|(oid, _)| *oid == dotted)
        .map_or(dotted.as_str(), |(_, name)| name);
    Some(name.to_string())
}

#[cfg(test)]
pub(crate) fn certificate_flight(cert: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    let list_len = cert.len() + 3;
    body.extend_from_slice(&(list_len as u32).to_be_bytes()[1..]);
    body.extend_from_slice(&(cert.len() as u32).to_be_bytes()[1..]);
    body.extend_from_slice(cert);
    let mut handshake = vec![HANDSHAKE_TYPE_CERTIFICATE];
    handshake.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    handshake.extend_from_slice(&[0, 2, 0, 0, 0]);
    handshake.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    handshake.extend_from_slice(&body);
    let mut record = vec![CONTENT_TYPE_HANDSHAKE, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 3];
    record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    const P224_CERT: &str = "webrtc/p224-self-signed.der";

    fn p256_certificate_der() -> Vec<u8> {
        let provider = rtc_dtls::crypto_provider::default_provider().unwrap();
        let cert = rtc_dtls::crypto::Certificate::generate_self_signed(
            vec!["peer".to_string()],
            provider.crypto(),
        )
        .unwrap();
        cert.certificate[0].as_ref().to_vec()
    }

    #[test]
    fn p224_certificate_is_named() {
        let der = test_fixtures::read(P224_CERT);
        assert_eq!(unsupported_curve(&der).as_deref(), Some("secp224r1"));
        assert_eq!(
            unsupported_curve_in_datagram(&certificate_flight(&der)).as_deref(),
            Some("secp224r1")
        );
    }

    #[test]
    fn p256_certificate_is_supported() {
        let der = p256_certificate_der();
        assert_eq!(unsupported_curve(&der), None);
        assert_eq!(
            unsupported_curve_in_datagram(&certificate_flight(&der)),
            None
        );
    }

    #[test]
    fn garbage_is_ignored() {
        assert_eq!(unsupported_curve_in_datagram(&[22, 254, 253, 0]), None);
        assert_eq!(unsupported_curve(&[0x30, 0x03, 0x02, 0x01, 0x00]), None);
    }
}
