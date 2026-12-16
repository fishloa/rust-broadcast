//! `udp_loopback` — an encrypted SRT connection over real UDP sockets on
//! 127.0.0.1, through the `tokio` adapter.
//!
//! An [`SrtListener`] binds an ephemeral port and accepts; an [`SrtSocket`]
//! connects to it with the same passphrase. Both sides run the HSv5 handshake,
//! exchange Key Material (AES-128, `draft-sharabayko-srt-01` §6), and the
//! caller sends ten payloads that arrive decrypted, in order.
//!
//! Every timeout, cadence and bound is the caller's: [`IoConfig`],
//! [`LinkCadence`] and [`ListenerLimits`] have no defaults.
//!
//! ```text
//! cargo run -p srt-runtime --features tokio --example udp_loopback
//! ```

use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_net::net::UdpOptions;
use broadcast_net::timeouts::Timeouts;
use srt_runtime::HandshakeConfig;
use srt_runtime::arq::{ArqBounds, ReceiverBounds, SenderBounds};
use srt_runtime::handshake_sm::{CryptoConfig, KeySeed};
use srt_runtime::io::{
    ChannelCapacities, IoConfig, ListenerLimits, SrtListener, SrtSocket, SrtSocketConfig,
};
use srt_runtime::link::LinkCadence;
use srt_runtime::livecc::MaxBwConfig;
use srt_runtime::packet::EncryptionField;

const MTU: u32 = 1500;
const PAYLOADS: usize = 10;
const PASSPHRASE: &str = "correct-horse-battery";

fn io_config() -> Result<IoConfig, srt_runtime::Error> {
    let timeouts = Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(5))
        .with_handshake(Duration::from_secs(5))
        .with_read_idle(Duration::from_secs(5))
        .with_write(Duration::from_secs(5));
    let cadence = LinkCadence {
        handshake_retransmit: Duration::from_millis(250),
        keepalive: Duration::from_secs(1),
        km_resend: Duration::from_millis(500),
        kmreq_min_interval: Duration::from_millis(100),
    };
    let listener = ListenerLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pending(16)
        .with_pending_tick(Duration::from_millis(100))
        .with_cookie_key_rotation(Duration::from_secs(60))
        .with_recent_accept_ttl(Duration::from_secs(10));
    let arq = ArqBounds::for_profile(broadcast_core::Profile::Headend)
        .with_receiver(
            ReceiverBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_tracked_window(1 << 18)
                .with_max_pending_skips(1024)
                .with_max_outstanding_acks(1024),
        )
        .with_sender(
            SenderBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_nak_seqs_per_packet(1 << 16)
                .with_min_retransmit_interval(Duration::from_millis(20))
                .with_pacing_burst_packets(16),
        );
    let channels = ChannelCapacities {
        rx: NonZeroUsize::new(4096).expect("non-zero"),
        unrouted: NonZeroUsize::new(1024).expect("non-zero"),
        send: NonZeroUsize::new(1024).expect("non-zero"),
        deliver: NonZeroUsize::new(4096).expect("non-zero"),
        accept: NonZeroUsize::new(16).expect("non-zero"),
    };
    let config = IoConfig::for_profile(broadcast_core::Profile::Headend)
        .with_max_datagram(MTU as usize)
        .with_timeouts(timeouts)
        .with_cadence(cadence)
        .with_listener(listener)
        .with_arq(arq)
        .with_drift_sample_count(1000)
        .with_channels(channels)
        .with_max_bw(MaxBwConfig::Set(125_000_000))
        .with_close(srt_runtime::io::CloseTimings::for_profile(
            broadcast_core::Profile::Server,
        ));
    config.validate()?;
    Ok(config)
}

/// One configuration for every connection: each derives its own Salt and SEK from `seed`.
fn handshake(seed: &KeySeed) -> Result<HandshakeConfig, srt_runtime::Error> {
    Ok(
        HandshakeConfig::for_profile(broadcast_core::Profile::Headend)
            .with_latency(Duration::from_millis(120))
            .with_mtu(MTU)
            .with_max_flow_window_size(8192)
            .with_retransmit_after(Duration::from_millis(250))
            .with_max_retries(12)
            .with_encryption_field(EncryptionField::Aes128)
            .with_crypto(Some(CryptoConfig::new(
                PASSPHRASE.as_bytes().to_vec(),
                seed.clone(),
            )?)),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A real host draws its seed from a CSPRNG or keeps it secret like a key.
    let seed = KeySeed::new(vec![0x5A; 32])?;
    let mut listener = SrtListener::bind(
        "127.0.0.1:0".parse::<std::net::SocketAddr>()?,
        SrtSocketConfig::new(handshake(&seed)?, io_config()?, UdpOptions::new()),
    )
    .await?;
    let addr = listener.local_addr()?;
    println!("listening on {addr}");
    let accept = tokio::spawn(async move { listener.accept().await });

    let mut caller = SrtSocket::connect(
        addr,
        SrtSocketConfig::new(handshake(&seed)?, io_config()?, UdpOptions::new()),
    )
    .await?;
    let mut receiver = accept.await??;
    println!("connected: AES-128 negotiated with a shared passphrase");

    for i in 0..PAYLOADS {
        caller.send(format!("payload {i}").as_bytes()).await?;
    }
    let mut received = Vec::new();
    while received.len() < PAYLOADS {
        match receiver.recv().await? {
            Some(payload) => received.push(String::from_utf8(payload.to_vec())?),
            None => break,
        }
    }
    println!("received {received:?}");
    if received.len() != PAYLOADS || received[0] != "payload 0" {
        return Err("expected every payload, decrypted and in order".into());
    }
    Ok(())
}
