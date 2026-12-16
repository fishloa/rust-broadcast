use broadcast_core::stage::Instant;
use srt_runtime::SrtPacket;

#[path = "../support/link.rs"]
mod link_support;

#[test]
fn link_fuzz_entry_reaches_arq_after_handshake() {
    let mut link = link_support::link(link_support::connect());
    let mut sent = Vec::new();
    let _ = link.poll_io(Instant::ZERO, &mut sent);
    assert_eq!(link.counts().unparseable, 0);

    let junk = [0xffu8; 2];
    assert!(SrtPacket::parse(&junk).is_err());
    let _ = link.on_datagram(&junk, Instant::from_micros(1000));
    assert_eq!(link.counts().unparseable, 1);

    let payload = link_support::datagram(0);
    let now = Instant::from_micros(2000);
    link.send(&payload, now);
    let _ = link.poll_io(Instant::from_micros(1_100_000), &mut sent);
    assert!(!sent.is_empty(), "link must answer keepalive after idle");
}
