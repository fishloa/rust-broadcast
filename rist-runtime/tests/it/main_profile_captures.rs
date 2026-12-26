//! The librist 0.2.18 Main Profile captures (`private/fixtures/rist/main-profile/`,
//! see its PROVENANCE.md): every UDP datagram both ways of a plain run, a
//! PSK AES-128 run, a two-path redundant run and a two-path load-share run,
//! recorded through a UDP proxy. Each record is a direction byte, a 16-bit
//! length and the datagram.
//!
//! Every datagram parses as a GRE packet and its payload as a tunnel
//! message, and both re-serialize byte for byte; the PSK run decrypts (and
//! re-encrypts) to the same transport stream as the plain run; and the two
//! paths of each multi-path run merge into one gapless RTP sequence.

use broadcast_core::{Parse, Serialize};
use core::time::Duration;
use rist_runtime::arq::{ArqConfig, Receiver};
use rist_runtime::tunnel::{GrePacket, ProtocolType, RistVersion, TunnelPayload, VsfPacket};
use rtp_packet::RtpPacket;

const DIR: &str = "rist/main-profile";
const SENDER_TO_RECEIVER: u8 = 0;
const RECORD_HEADER: usize = 3;
const PT_MP2T: u8 = 33;
const TS_SYNC: u8 = 0x47;

pub(crate) struct Datagram {
    pub(crate) from_sender: bool,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) fn capture(name: &str) -> Option<Vec<Datagram>> {
    let path = test_fixtures::require(&format!("{DIR}/{name}.dgrams"), "main_profile_captures")?;
    let file = std::fs::read(path).unwrap();
    let mut out = Vec::new();
    let mut at = 0;
    while at < file.len() {
        let len = usize::from(u16::from_be_bytes([file[at + 1], file[at + 2]]));
        out.push(Datagram {
            from_sender: file[at] == SENDER_TO_RECEIVER,
            bytes: file[at + RECORD_HEADER..at + RECORD_HEADER + len].to_vec(),
        });
        at += RECORD_HEADER + len;
    }
    assert_eq!(at, file.len(), "{name}: trailing partial record");
    Some(out)
}

#[derive(Default, Debug, PartialEq)]
struct Census {
    keep_alive: usize,
    legacy_keep_alive: usize,
    reduced_overhead: usize,
    legacy_reduced_overhead: usize,
    reserved_vsf: usize,
    full_datagram: usize,
}

fn classify(census: &mut Census, payload: &TunnelPayload<'_>) {
    match payload {
        TunnelPayload::Vsf(VsfPacket::KeepAlive(k)) => {
            assert!(k.capabilities.bonding && k.capabilities.seamless_switching);
            assert!(k.capabilities.reduced_overhead);
            census.keep_alive += 1;
        }
        TunnelPayload::Vsf(VsfPacket::ReducedOverhead(_)) => census.reduced_overhead += 1,
        TunnelPayload::Vsf(VsfPacket::Reserved { subtype, .. }) => {
            assert!(*subtype >= 0x8000, "a reserved control subtype");
            census.reserved_vsf += 1;
        }
        TunnelPayload::LegacyKeepAlive(_) => census.legacy_keep_alive += 1,
        TunnelPayload::LegacyReducedOverhead(_) => census.legacy_reduced_overhead += 1,
        TunnelPayload::FullDatagram(ip) => {
            assert_eq!(ip[0] >> 4, 4, "an IPv4 header");
            census.full_datagram += 1;
        }
        other => panic!("unexpected payload {other:?}"),
    }
}

fn round_trip_clear(name: &str) -> Option<Census> {
    let all = capture(name)?;
    let mut census = Census::default();
    for (i, d) in all.iter().enumerate() {
        let packet = GrePacket::parse(&d.bytes).unwrap_or_else(|e| panic!("{name} #{i}: {e}"));
        assert_eq!(packet.try_to_bytes().unwrap(), d.bytes, "{name} #{i}");
        assert!(packet.header.nonce.is_none());
        assert!(packet.header.sequence.is_some(), "librist always sets S");
        let expected_rv = if packet.header.protocol_type == ProtocolType::Vsf
            || packet.header.protocol_type == ProtocolType::Ipv4
        {
            RistVersion::Tr2022
        } else {
            RistVersion::Tr2021
        };
        assert_eq!(packet.header.rist_version, expected_rv, "{name} #{i}");
        let payload = TunnelPayload::parse_for(packet.header.protocol_type, packet.body)
            .unwrap_or_else(|e| panic!("{name} #{i}: {e}"));
        assert_eq!(payload.try_to_bytes().unwrap(), packet.body, "{name} #{i}");
        classify(&mut census, &payload);
    }
    Some(census)
}

/// The MPEG-TS payloads of the sender's RTP packets, by RTP sequence number.
fn media(
    name: &str,
    mut clear: impl FnMut(&GrePacket<'_>) -> Vec<u8>,
) -> Option<Vec<(u16, Vec<u8>)>> {
    let mut out = Vec::new();
    for d in capture(name)?.iter().filter(|d| d.from_sender) {
        let packet = GrePacket::parse(&d.bytes).unwrap();
        let body = clear(&packet);
        let payload = TunnelPayload::parse_for(packet.header.protocol_type, &body).unwrap();
        let Some(udp) = payload.reduced_overhead() else {
            continue;
        };
        let Ok(rtp) = RtpPacket::parse(udp.payload) else {
            continue;
        };
        if rtp.payload_type == PT_MP2T {
            assert_eq!(rtp.payload[0], TS_SYNC);
            out.push((rtp.sequence_number.get(), rtp.payload.to_vec()));
        }
    }
    Some(out)
}

fn concatenated(mut packets: Vec<(u16, Vec<u8>)>) -> Vec<u8> {
    packets.sort_by_key(|(seq, _)| *seq);
    packets.into_iter().flat_map(|(_, p)| p).collect()
}

#[test]
fn every_clear_datagram_round_trips() {
    let Some(plain) = round_trip_clear("main-plain") else {
        return;
    };
    assert_eq!(
        plain,
        Census {
            keep_alive: 22,
            legacy_keep_alive: 3,
            reduced_overhead: 1276,
            legacy_reduced_overhead: 4,
            reserved_vsf: 6,
            full_datagram: 1,
        }
    );
    for name in [
        "main-bonded-pathA",
        "main-bonded-pathB",
        "main-loadshare-pathA",
        "main-loadshare-pathB",
    ] {
        let c = round_trip_clear(name).unwrap();
        assert!(
            c.reduced_overhead > 700 && c.keep_alive >= 20,
            "{name}: {c:?}"
        );
    }
}

#[cfg(feature = "psk")]
mod psk {
    use super::*;
    use broadcast_core::Profile;
    use broadcast_core::stage::Instant;
    use rist_runtime::tunnel::PskKeyLength;
    use rist_runtime::tunnel::psk::{
        KeyStanding, Passphrase, PskDecryptor, PskKey, PskLimits, PskRefusal,
    };

    const PASSPHRASE: &[u8] = b"testpassphrase123";

    fn decryptor(passphrase: &[u8]) -> PskDecryptor {
        PskDecryptor::new(
            Passphrase::new(passphrase),
            PskLimits::for_profile(Profile::Server),
        )
        .unwrap()
    }

    #[test]
    fn the_psk_run_decrypts_to_the_plain_runs_stream() {
        let Some(all) = capture("main-psk-aes128") else {
            return;
        };
        let mut ciphers = [decryptor(PASSPHRASE), decryptor(PASSPHRASE)];
        let mut on_trial = [0, 0];
        let mut keys: Vec<(u32, PskKey)> = Vec::new();
        let mut census = Census::default();
        for (i, d) in all.iter().enumerate() {
            let packet = GrePacket::parse(&d.bytes).unwrap();
            assert_eq!(packet.try_to_bytes().unwrap(), d.bytes, "#{i}");
            let header = packet.header;
            assert_eq!(header.key_length, PskKeyLength::Aes128);
            let side = usize::from(d.from_sender);
            let opened = ciphers[side]
                .open(&packet, Instant::from_millis(i as u64))
                .unwrap_or_else(|e| panic!("#{i}: {e}"));
            on_trial[side] += usize::from(opened.standing() == KeyStanding::Trial);
            let clear = opened.into_clear();
            let payload = TunnelPayload::parse_for(header.protocol_type, &clear)
                .unwrap_or_else(|e| panic!("#{i}: {e}"));
            classify(&mut census, &payload);
            let mut again = payload.try_to_bytes().unwrap();
            assert_eq!(again, clear, "#{i}");
            let nonce = header.nonce.unwrap();
            if !keys.iter().any(|(n, _)| *n == nonce.get()) {
                let key = PskKey::derive(&Passphrase::new(PASSPHRASE), nonce, header.key_length);
                keys.push((nonce.get(), key));
            }
            let key = &keys.iter().find(|(n, _)| *n == nonce.get()).unwrap().1;
            key.apply_keystream(header.sequence.unwrap(), &mut again);
            assert_eq!(again, packet.body, "#{i}: re-encryption");
        }
        assert_eq!(census.full_datagram, 1);
        assert!(census.reduced_overhead > 1200);
        assert_eq!(keys.len(), 2, "one nonce per direction");
        for c in &ciphers {
            assert_eq!(c.derivations(), 1, "one key per direction, derived once");
            assert!(c.adopted().is_some());
        }
        assert_eq!(
            on_trial,
            [0, 0],
            "librist's first keep-alive adopts its key (§5.6.2)"
        );

        let mut fresh = decryptor(PASSPHRASE);
        let mut n = 0;
        let decrypt = |p: &GrePacket<'_>| {
            n += 1;
            fresh.open(p, Instant::from_millis(n)).unwrap().into_clear()
        };
        let secret = concatenated(media("main-psk-aes128", decrypt).unwrap());
        let plain = concatenated(media("main-plain", |p| p.body.to_vec()).unwrap());
        assert_eq!(secret.len(), 1_181_956);
        assert_eq!(secret, plain);
    }

    #[test]
    fn a_wrong_passphrase_does_not_decrypt() {
        let Some(all) = capture("main-psk-aes128") else {
            return;
        };
        let mut wrong = decryptor(b"not the passphrase");
        for (i, d) in all.iter().enumerate().take(200) {
            let packet = GrePacket::parse(&d.bytes).unwrap();
            let refusal = wrong.open(&packet, Instant::from_millis(i as u64 * 1000));
            assert!(
                matches!(
                    refusal,
                    Err(PskRefusal::Unverified | PskRefusal::DerivationBudget)
                ),
                "#{i}: {refusal:?}"
            );
        }
        assert_eq!(wrong.adopted(), None);
    }
}

type Numbered = Vec<(u16, Vec<u8>)>;

/// The two paths of a multi-path run fed, alternately, to the one ARQ
/// receive buffer (TR-06-1 §5.4 has the receiver put the packets from those
/// paths back together in one buffer, as described in section 5.3). Returns what it delivered, in order, and
/// how many arrivals were copies of a packet already delivered.
fn merged(prefix: &str) -> Option<(Numbered, usize)> {
    let a = media(&format!("{prefix}-pathA"), |p| p.body.to_vec())?;
    let b = media(&format!("{prefix}-pathB"), |p| p.body.to_vec())?;
    let mut rx = Receiver::new(ArqConfig::appendix_b_defaults());
    let mut payloads = std::collections::BTreeMap::new();
    let mut delivered = Vec::new();
    let mut duplicates = 0;
    let (mut ia, mut ib) = (a.into_iter(), b.into_iter());
    let mut now = Duration::ZERO;
    loop {
        let (x, y) = (ia.next(), ib.next());
        if x.is_none() && y.is_none() {
            break;
        }
        for (seq, payload) in [x, y].into_iter().flatten() {
            now += Duration::from_millis(1);
            if payloads.contains_key(&seq) {
                duplicates += 1;
                assert!(
                    rx.feed(seq, now).delivered.is_empty(),
                    "{prefix}: {seq} twice"
                );
                continue;
            }
            payloads.insert(seq, payload);
            delivered.extend(rx.feed(seq, now).delivered);
        }
    }
    let after = rx.tick(now + Duration::from_secs(10));
    assert!(
        after.due.is_empty() && after.given_up.is_empty(),
        "{prefix}: a hole"
    );
    assert_eq!(rx.missing_count(), 0, "{prefix}");
    Some((
        delivered
            .into_iter()
            .map(|seq| (seq, payloads.remove(&seq).unwrap()))
            .collect(),
        duplicates,
    ))
}

#[test]
fn redundant_and_load_shared_paths_merge_into_the_senders_sequence() {
    let Some((redundant, dup_r)) = merged("main-bonded") else {
        return;
    };
    let (shared, dup_s) = merged("main-loadshare").unwrap();
    for (name, run) in [("redundant", &redundant), ("load share", &shared)] {
        let seqs: Vec<u16> = run.iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, (0..=985).collect::<Vec<u16>>(), "{name}");
    }
    assert_eq!(dup_r, 986, "every packet arrives twice on redundant paths");
    assert_eq!(dup_s, 0, "load-shared paths carry each packet once");
    let a = media("main-loadshare-pathA", |p| p.body.to_vec()).unwrap();
    let b = media("main-loadshare-pathB", |p| p.body.to_vec()).unwrap();
    assert!(a.iter().all(|(s, _)| s % 2 == 0) && b.iter().all(|(s, _)| s % 2 == 1));
    assert_eq!(
        concatenated(redundant),
        concatenated(shared),
        "both multi-path runs carry the same stream"
    );
}
