//! An `rtsps://` pull and push and an `rtmps://` push to a server whose
//! certificate a private CA issued and that asks for a client certificate
//! (#5254, #5248), from the route's JSON to the first request the server reads.

use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};

use super::damaged_archive_start::Origin;
use crate::config::{Config, Route};
use crate::support::shared_it::fixture_string;
use crate::{ConfigField, MultimuxError};

const DEADLINE: Duration = Duration::from_secs(30);
/// The first RTMP message of a client, C0 and C1, whose random part may hold no line end.
const RTMP_OPENING_BYTES: usize = 1537;

struct Pki {
    dir: test_fixtures::process::Scratch,
    server: Arc<rustls::ServerConfig>,
    client_key_der: Vec<u8>,
}

impl Pki {
    fn new() -> Self {
        let dir = test_fixtures::process::scratch_dir("multimux-rtsps-pki");
        let ca_key = KeyPair::generate().expect("CA key");
        let mut ca = CertificateParams::new(Vec::new()).expect("CA");
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_certificate = ca.self_signed(&ca_key).expect("CA certificate");
        let issuer = Issuer::from_params(&ca, &ca_key);
        let issue = |name: &str| {
            let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
            let certificate = CertificateParams::new(vec![name.to_string()])
                .expect("parameters")
                .signed_by(&key, &issuer)
                .expect("certificate");
            (certificate, key)
        };
        let (server, server_key) = issue("localhost");
        let (client, client_key) = issue("encoder.test");
        for (name, pem) in [
            ("ca.pem", ca_certificate.pem()),
            ("client.pem", client.pem()),
            ("client.key", client_key.serialize_pem()),
            ("other.key", server_key.serialize_pem()),
        ] {
            std::fs::write(dir.join(name), pem).expect("PEM file");
        }

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca_certificate.der().clone()).expect("CA");
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::clone(&provider),
        )
        .build()
        .expect("client verifier");
        let server = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![CertificateDer::from(server.der().to_vec())],
                PrivateKeyDer::try_from(server_key.serialize_der()).expect("server key"),
            )
            .expect("server identity");
        Self {
            dir,
            server: Arc::new(server),
            client_key_der: client_key.serialize_der(),
        }
    }

    fn file(&self, name: &str) -> String {
        self.dir.join(name).to_string_lossy().into_owned()
    }

    /// The keys that let a client in.
    fn keys(&self) -> Value {
        json!({
            "ca_certificate_pem_file": self.file("ca.pem"),
            "client_certificate": {
                "certificate_pem_file": self.file("client.pem"),
                "private_key_pem_file": self.file("client.key"),
            },
        })
    }

    /// A server that tells, for each connection, the first request line it
    /// read over TLS from a client whose certificate it accepted, or why there
    /// was none.
    fn listen(&self) -> (String, mpsc::Receiver<Result<String, String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let config = Arc::clone(&self.server);
        let (told, seen) = mpsc::channel();
        std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.expect("accept");
                tcp.set_read_timeout(Some(DEADLINE)).expect("timeout");
                let connection =
                    rustls::ServerConnection::new(Arc::clone(&config)).expect("connection");
                let mut tls = rustls::StreamOwned::new(connection, tcp);
                let mut line = Vec::new();
                let mut byte = [0u8; 1];
                let read = loop {
                    match tls.read_exact(&mut byte) {
                        Ok(()) if byte == *b"\n" || line.len() == RTMP_OPENING_BYTES - 1 => {
                            break Ok(());
                        }
                        Ok(()) => line.push(byte[0]),
                        Err(error) => break Err(error.to_string()),
                    }
                };
                let line = String::from_utf8_lossy(&line).trim_end().to_string();
                if told.send(read.map(|()| line)).is_err() {
                    return;
                }
            }
        });
        (format!("rtsps://localhost:{port}/live/cam"), seen)
    }
}

fn merged(mut object: Value, keys: &Value) -> Value {
    let object_map = object.as_object_mut().expect("object");
    for (key, value) in keys.as_object().expect("keys") {
        object_map.insert(key.clone(), value.clone());
    }
    object
}

fn pull(url: &str, keys: &Value) -> Route {
    let input = merged(json!({"type": "rtsp", "url": url}), keys);
    serde_json::from_value(json!({"name": "in", "input": input, "outputs": ["llhls"]}))
        .expect("route")
}

fn push(url: &str, keys: &Value) -> Route {
    let input = json!({"type": "file", "path": fixture_string("ts/h264-aac.ts"), "loop": true});
    let output = json!({"rtsp_push": merged(json!({"url": url}), keys)});
    serde_json::from_value(json!({"name": "out", "input": input, "outputs": ["llhls", output]}))
        .expect("route")
}

fn rtmp_push(url: &str, keys: &Value) -> Route {
    let url = url.replacen("rtsp", "rtmp", 1);
    let input = json!({"type": "file", "path": fixture_string("ts/h264-aac.ts"), "loop": true});
    let output = json!({"rtmp_push": merged(json!({"url": url}), keys)});
    serde_json::from_value(json!({"name": "out", "input": input, "outputs": ["llhls", output]}))
        .expect("route")
}

async fn first_request(
    pki: &Pki,
    route: fn(&str, &Value) -> Route,
    keys: &Value,
) -> Result<String, String> {
    let (url, seen) = pki.listen();
    let _origin = Origin::start(vec![route(&url, keys)], false);
    tokio::task::spawn_blocking(move || seen.recv_timeout(DEADLINE).expect("a connection"))
        .await
        .expect("join")
}

async fn reaches_the_server(route: fn(&str, &Value) -> Route, expected: fn(&str) -> bool) {
    let pki = Pki::new();
    let request = first_request(&pki, route, &pki.keys())
        .await
        .expect("let in");
    assert!(expected(&request), "{request:?}");

    let mut no_certificate = pki.keys();
    no_certificate["client_certificate"] = Value::Null;
    first_request(&pki, route, &no_certificate)
        .await
        .expect_err("the server asks for a client certificate");

    let mut no_ca = pki.keys();
    no_ca["ca_certificate_pem_file"] = Value::Null;
    first_request(&pki, route, &no_ca)
        .await
        .expect_err("the system does not know the private CA");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_trusts_the_private_ca_and_presents_its_certificate() {
    reaches_the_server(pull, |request| {
        request.starts_with("OPTIONS ") && request.ends_with("RTSP/2.0")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_trusts_the_private_ca_and_presents_its_certificate() {
    reaches_the_server(push, |request| request.ends_with("RTSP/1.0")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_rtmp_push_trusts_the_private_ca_and_presents_its_certificate() {
    const RTMP_VERSION: char = '\u{3}';
    reaches_the_server(rtmp_push, |opening| opening.starts_with(RTMP_VERSION)).await;
}

fn refused(route: Route) -> (ConfigField, String) {
    match Config::default().with_routes(vec![route]).validate() {
        Err(MultimuxError::ConfigInvalid { field, reason }) => (field, reason),
        other => panic!("expected ConfigInvalid, got {other:?}"),
    }
}

#[test]
fn files_that_cannot_be_used_are_refused_with_the_configuration() {
    const RTSPS: &str = "rtsps://localhost/live";
    let pki = Pki::new();
    for (route, ca_field, client_field) in [
        (
            pull as fn(&str, &Value) -> Route,
            ConfigField::RoutesInputCaCertificatePemFile,
            ConfigField::RoutesInputClientCertificate,
        ),
        (
            push,
            ConfigField::RoutesOutputsCaCertificatePemFile,
            ConfigField::RoutesOutputsClientCertificate,
        ),
        (
            rtmp_push,
            ConfigField::RoutesOutputsCaCertificatePemFile,
            ConfigField::RoutesOutputsClientCertificate,
        ),
    ] {
        Config::default()
            .with_routes(vec![route(RTSPS, &pki.keys())])
            .validate()
            .expect("usable files");
        for path in ["missing.pem", "client.key"] {
            let mut keys = pki.keys();
            keys["ca_certificate_pem_file"] = pki.file(path).into();
            let (field, reason) = refused(route(RTSPS, &keys));
            assert_eq!(field, ca_field);
            assert!(reason.contains(path), "{reason}");
        }
        for path in ["missing.pem", "client.pem", "other.key"] {
            let mut keys = pki.keys();
            keys["client_certificate"]["private_key_pem_file"] = pki.file(path).into();
            let (field, reason) = refused(route(RTSPS, &keys));
            assert_eq!(field, client_field);
            assert!(reason.contains(path), "{reason}");
        }
        let (field, reason) = refused(route("rtsp://localhost/live", &pki.keys()));
        assert_eq!(field, ca_field);
        assert!(
            reason.contains("rtsps://") || reason.contains("rtmps://"),
            "{reason}"
        );
    }
}

/// A key file whose line breaks were lost is quoted by the PEM parser.
#[test]
fn an_error_of_a_key_file_never_quotes_it() {
    let pki = Pki::new();
    let one_line = std::fs::read_to_string(pki.file("client.key"))
        .expect("key")
        .replace('\n', "");
    std::fs::write(pki.file("client.key"), &one_line).expect("one line");
    let (_, reason) = refused(pull("rtsps://localhost/live", &pki.keys()));
    let key = one_line.split("-----").nth(2).expect("the key");
    let as_numbers = format!("{:?}", &key.as_bytes()[..8]);
    let as_numbers = as_numbers.trim_matches(['[', ']']);
    assert!(
        !reason.contains(&key[..8]) && !reason.contains(as_numbers),
        "{reason}"
    );
    assert!(reason.contains("client.key"), "{reason}");
}

#[test]
fn a_key_openssl_wrote_in_the_ec_format_is_accepted() {
    const SEC1_P256_LEN: usize = 109;
    const KIND: &str = "EC PRIVATE KEY";
    let pki = Pki::new();
    let sec1 = &pki.client_key_der[pki.client_key_der.len() - SEC1_P256_LEN..];
    let pem = format!(
        "-----BEGIN {KIND}-----\n{}\n-----END {KIND}-----\n",
        broadcast_common::base64::base64_encode(sec1)
    );
    std::fs::write(pki.file("client.key"), pem).expect("key");
    Config::default()
        .with_routes(vec![pull("rtsps://localhost/live", &pki.keys())])
        .validate()
        .expect("usable key");
}

#[test]
fn the_files_stay_inside_the_allowed_roots() {
    let pki = Pki::new();
    let elsewhere = test_fixtures::process::scratch_dir("multimux-rtsps-roots");
    let root = |dir: &Path| vec![dir.canonicalize().expect("root")];
    for (route, field) in [
        (
            pull as fn(&str, &Value) -> Route,
            ConfigField::RoutesInputCaCertificatePemFile,
        ),
        (push, ConfigField::RoutesOutputsCaCertificatePemFile),
        (rtmp_push, ConfigField::RoutesOutputsCaCertificatePemFile),
    ] {
        let mut route = route("rtsps://localhost/live", &pki.keys());
        route.input = match route.input {
            crate::config::InputSpec::File { .. } => pull("rtsp://localhost/", &json!({})).input,
            input => input,
        };
        crate::config::check_route_paths(&root(&pki.dir), &route).expect("inside");
        match crate::config::check_route_paths(&root(&elsewhere), &route) {
            Err(MultimuxError::ConfigInvalid { field: refused, .. }) => assert_eq!(refused, field),
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }
}
