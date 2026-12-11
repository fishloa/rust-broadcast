#![no_main]

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Profile, Serialize};
use libfuzzer_sys::fuzz_target;
use rist_runtime::tunnel::endpoint::{
    NonceSource, PskConfig, PskLimits, Role, Tunnel, TunnelConfig, TunnelTimings,
};
use rist_runtime::tunnel::psk::{Passphrase, PskDecryptor};
use rist_runtime::tunnel::{GrePacket, MacAddress, ProtocolType, PskKeyLength, TunnelPayload};

const PROTOCOLS: [ProtocolType; 5] = [
    ProtocolType::Vsf,
    ProtocolType::LegacyKeepAlive,
    ProtocolType::LegacyReducedOverhead,
    ProtocolType::Ipv4,
    ProtocolType::Eapol,
];

struct Counter(u32);

impl NonceSource for Counter {
    fn random_u32(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }
}

fuzz_target!(|data: &[u8]| {
    // VSF TR-06-2 tunnel packets: the GRE packet and every payload decoder
    // re-serialize byte for byte, and the endpoint never panics on input.
    if let Ok(packet) = GrePacket::parse(data) {
        assert_eq!(packet.try_to_bytes().unwrap(), data, "GRE packet");
        if packet.header.nonce.is_some() {
            let limits = PskLimits::for_profile(Profile::Embedded);
            if let Ok(mut keys) = PskDecryptor::new(Passphrase::new(b"fuzz"), limits) {
                let _ = keys.open(&packet, Instant::from_millis(1));
                let _ = keys.open(&packet, Instant::from_millis(2));
            }
        }
    }
    for protocol in PROTOCOLS {
        if let Ok(payload) = TunnelPayload::parse_for(protocol, data) {
            assert_eq!(payload.try_to_bytes().unwrap(), data, "{protocol}");
        }
    }
    let timings = TunnelTimings::for_profile(Profile::Server);
    let config = TunnelConfig::new(Role::Server, MacAddress::new([2; 6]), timings);
    let mut plain = Tunnel::new(config.clone()).unwrap();
    let _ = plain.on_datagram(data, Instant::from_millis(1));
    let psk = PskConfig::new(
        Passphrase::new(b"fuzz"),
        PskKeyLength::Aes256,
        PskLimits::for_profile(Profile::Embedded).with_max_derivations(1),
    );
    let mut secret = Tunnel::with_psk(config, psk, Box::new(Counter(0))).unwrap();
    let _ = secret.on_datagram(data, Instant::from_millis(1));
    while plain.poll().is_some() || secret.poll().is_some() {}
});
