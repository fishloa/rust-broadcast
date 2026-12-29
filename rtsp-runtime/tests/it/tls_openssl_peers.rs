//! The provider against real `openssl s_server` peers: a TLS 1.2-only, a TLS 1.3-only and a
//! single-group peer, through `tls::connect` and through a plain rustls client.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rtsp_runtime::tls::{TlsClientConfig, TlsRoots, connect};
use rtsp_runtime::tls_provider::crypto_provider;
use test_fixtures::process::{
    KillOnDrop, output_bounded, require_tool, scratch_dir, spawn_group, tool,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DEADLINE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const REQUEST: &[u8] = b"GET / HTTP/1.0\r\n\r\n";
const TOOL_ENV: &str = "RUST_BROADCAST_OPENSSL";

fn openssl(args: &[&str]) {
    let output = output_bounded(Command::new(tool("openssl")).args(args), DEADLINE)
        .expect("run openssl");
    assert!(
        output.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Peer {
    _process: KillOnDrop,
    port: u16,
}

struct Identity {
    dir: test_fixtures::process::Scratch,
}

impl Identity {
    fn new() -> Self {
        let dir = scratch_dir("rtsp-runtime-openssl-peers");
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-keyout",
            &path("key.pem"),
            "-out",
            &path("cert.pem"),
            "-days",
            "2",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
        ]);
        openssl(&[
            "x509",
            "-in",
            &path("cert.pem"),
            "-outform",
            "der",
            "-out",
            &path("cert.der"),
        ]);
        Self { dir }
    }

    fn der(&self) -> Vec<u8> {
        std::fs::read(self.dir.join("cert.der")).expect("certificate DER")
    }

    fn serve(&self, extra: &[&str]) -> Peer {
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("free port")
            .local_addr()
            .expect("address")
            .port();
        let file = |name: &str| self.dir.join(name);
        let mut command = Command::new(tool("openssl"));
        command
            .arg("s_server")
            .args(["-accept", &format!("127.0.0.1:{port}")])
            .arg("-cert")
            .arg(file("cert.pem"))
            .arg("-key")
            .arg(file("key.pem"))
            .arg("-www")
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let process = spawn_group(&mut command).expect("start openssl s_server");
        wait_for(port, &self.dir);
        Peer {
            _process: process,
            port,
        }
    }
}

fn wait_for(port: u16, _keep: &Path) {
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < DEADLINE, "s_server never listened");
        std::thread::sleep(POLL);
    }
}

fn gate() -> bool {
    require_tool("openssl", "version", TOOL_ENV)
}

async fn fetch_through_connect(peer: &Peer, identity: &Identity) {
    let config = TlsClientConfig::new(TlsRoots::Certificates(vec![identity.der()]));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", peer.port))
        .await
        .expect("connect");
    let mut stream = connect(tcp, "localhost", &config).await.expect("handshake");
    stream.write_all(REQUEST).await.expect("request");
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.expect("reply");
    assert!(
        String::from_utf8_lossy(&reply).contains("200 ok"),
        "reply: {}",
        String::from_utf8_lossy(&reply)
    );
}

fn negotiated(peer: &Peer, identity: &Identity) -> (String, String, String) {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(identity.der()))
        .expect("root");
    let config = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("name");
    let mut connection = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let mut tcp = TcpStream::connect(("127.0.0.1", peer.port)).expect("tcp");
    tcp.set_read_timeout(Some(DEADLINE)).expect("timeout");
    let mut tls = rustls::Stream::new(&mut connection, &mut tcp);
    tls.write_all(REQUEST).expect("request");
    let mut head = [0_u8; 16];
    tls.read_exact(&mut head).expect("reply");
    assert!(head.starts_with(b"HTTP/1.0 200 ok"));
    (
        format!("{:?}", connection.protocol_version().expect("version")),
        format!(
            "{:?}",
            connection.negotiated_cipher_suite().expect("suite").suite()
        ),
        format!(
            "{:?}",
            connection
                .negotiated_key_exchange_group()
                .expect("group")
                .name()
        ),
    )
}

#[tokio::test]
async fn a_tls_1_2_only_peer_is_reached() {
    if !gate() {
        return;
    }
    let identity = Identity::new();
    let peer = identity.serve(&["-tls1_2"]);
    fetch_through_connect(&peer, &identity).await;
    let (version, suite, group) = negotiated(&peer, &identity);
    eprintln!("tls1.2-only peer: {version} {suite} {group}");
    assert_eq!(version, "TLSv1_2");
    assert!(suite.starts_with("TLS_ECDHE_ECDSA_WITH_"), "{suite}");
}

#[tokio::test]
async fn a_tls_1_3_only_peer_is_reached() {
    if !gate() {
        return;
    }
    let identity = Identity::new();
    let peer = identity.serve(&["-tls1_3"]);
    fetch_through_connect(&peer, &identity).await;
    let (version, suite, group) = negotiated(&peer, &identity);
    eprintln!("tls1.3-only peer: {version} {suite} {group}");
    assert_eq!(version, "TLSv1_3");
    assert!(suite.starts_with("TLS13_"), "{suite}");
}

#[tokio::test]
async fn a_peer_with_only_x25519_is_reached_after_a_retry() {
    if !gate() {
        return;
    }
    let identity = Identity::new();
    let peer = identity.serve(&["-tls1_3", "-groups", "X25519"]);
    fetch_through_connect(&peer, &identity).await;
    let (version, _, group) = negotiated(&peer, &identity);
    eprintln!("x25519-only peer: {version} {group}");
    assert_eq!(group, "X25519");
}

#[tokio::test]
async fn a_peer_with_only_p256_is_reached_after_a_retry() {
    if !gate() {
        return;
    }
    let identity = Identity::new();
    let peer = identity.serve(&["-tls1_3", "-groups", "P-256"]);
    fetch_through_connect(&peer, &identity).await;
    let (_, _, group) = negotiated(&peer, &identity);
    eprintln!("p256-only peer: {group}");
    assert_eq!(group, "secp256r1");
}

#[tokio::test]
async fn a_peer_offering_every_group_and_version_is_reached() {
    if !gate() {
        return;
    }
    let identity = Identity::new();
    let peer = identity.serve(&[]);
    fetch_through_connect(&peer, &identity).await;
    let (version, suite, group) = negotiated(&peer, &identity);
    eprintln!("default peer: {version} {suite} {group}");
}
