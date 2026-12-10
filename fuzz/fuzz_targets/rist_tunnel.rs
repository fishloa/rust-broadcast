#![no_main]

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use rist_runtime::tunnel::endpoint::{PskConfig, Role, Tunnel, TunnelConfig, TunnelTimings};
use rist_runtime::tunnel::psk::{Passphrase, PskCipher};
use rist_runtime::tunnel::{
    GrePacket, MacAddress, Nonce, ProtocolType, PskKeyLength, TunnelPayload,
};

const PROTOCOLS: [ProtocolType; 5] = [
    ProtocolType::Vsf,
    ProtocolType::LegacyKeepAlive,
    ProtocolType::LegacyReducedOverhead,
    ProtocolType::Ipv4,
    ProtocolType::Eapol,
];

fuzz_target!(|data: &[u8]| {
    // VSF TR-06-2 tunnel packets: the GRE packet and every payload decoder
    // re-serialize byte for byte, and the endpoint never panics on input.
    if let Ok(packet) = GrePacket::parse(data) {
        assert_eq!(packet.try_to_bytes().unwrap(), data, "GRE packet");
        if packet.header.nonce.is_some() {
            let mut cipher = PskCipher::new(Passphrase::new(b"fuzz"));
            let _ = cipher.decrypt(&packet, PskKeyLength::Aes128);
        }
    }
    for protocol in PROTOCOLS {
        if let Ok(payload) = TunnelPayload::parse_for(protocol, data) {
            assert_eq!(payload.try_to_bytes().unwrap(), data, "{protocol}");
        }
    }
    let config = TunnelConfig::new(Role::Server, MacAddress::new([2; 6]), TunnelTimings::tr06_2());
    let mut plain = Tunnel::new(config.clone()).unwrap();
    let _ = plain.on_datagram(data, Instant::from_millis(1));
    let psk = PskConfig::new(Passphrase::new(b"fuzz"), Nonce::new(1), PskKeyLength::Aes256).unwrap();
    let mut secret = Tunnel::new(config.with_psk(psk)).unwrap();
    let _ = secret.on_datagram(data, Instant::from_millis(1));
    while plain.poll().is_some() || secret.poll().is_some() {}
});
