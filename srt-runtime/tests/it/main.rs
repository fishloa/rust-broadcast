mod arq_recovery;
mod crypto_handshake;
mod crypto_vectors;
mod error_variants;
mod filecc_congestion;
mod handshake_round_trip;
mod handshake_timestamps;
mod handshake_wire_pin;
mod io_close_tail;
mod io_concurrent_listener;
mod io_config;
mod io_connection_keys;
mod io_damage;
mod io_encryption_refusals;
mod io_forwarder_abort_on_drop;
mod io_handshake;
mod io_isn_socket_id_randomization;
mod io_listener_lifecycle;
mod io_loopback;
mod io_loss_recovery;
mod io_rendezvous;
mod io_udp_options;
mod libsrt_crypto_interop;
mod libsrt_fixtures;
mod libsrt_interop;
mod libsrt_key_refresh_interop;
mod libsrt_loss;
mod libsrt_media;
mod libsrt_rendezvous;
mod libsrt_spawn_retry;
#[cfg(feature = "link")]
mod link_fuzz_entry;
mod livecc_pacing;
mod no_panic;
mod numbers;
mod pacing_throughput;
mod packet_edges;
#[cfg(all(feature = "crypto", feature = "link"))]
mod passphrase_implies_encryption;
mod rendezvous_negative;
mod rendezvous_round_trip;
mod retransmit_timestamp;
mod rfc_vectors;
mod send_sync;
#[cfg(feature = "link")]
mod srt_fuzz_seed;
mod tokio_crypto_interop;
mod trait_round_trip;
mod tsbpd_delivery;
#[cfg(feature = "std")]
mod url_table;

pub const DRIFT_WINDOW: core::num::NonZeroU32 =
    core::num::NonZeroU32::new(1000).expect("non-zero test drift window");

pub fn handshake_config() -> srt_runtime::handshake_sm::HandshakeConfig {
    srt_runtime::handshake_sm::HandshakeConfig::for_profile(broadcast_core::Profile::Headend)
        .with_latency(std::time::Duration::from_millis(120))
        .with_mtu(1500)
        .with_max_flow_window_size(8192)
        .with_retransmit_after(std::time::Duration::from_micros(83_333))
        .with_max_retries(12)
}

pub const ARQ_BOUNDS: srt_runtime::arq::ArqBounds =
    srt_runtime::arq::ArqBounds::for_profile(broadcast_core::Profile::Headend)
        .with_receiver(
            srt_runtime::arq::ReceiverBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_tracked_window(1 << 18)
                .with_max_pending_skips(1024)
                .with_max_outstanding_acks(1024),
        )
        .with_sender(
            srt_runtime::arq::SenderBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_nak_seqs_per_packet(1 << 16)
                .with_min_retransmit_interval(std::time::Duration::from_millis(20))
                .with_pacing_burst_packets(16),
        );

/// A default handshake that does not advertise TLPKTDROP, for tests whose
/// contract is that every loss is recovered by retransmission. Advertising it
/// licenses a receiver to skip a gap once its latency passes and, per libsrt
/// 1.5.5 `CUDT::sndDropTooLate` (gated on the *peer's* flag), a libsrt sender
/// to drop what it has buffered for over max(latency, 1000 ms) + 20 ms and
/// answer the NAK with a DROPREQ — both legitimate outcomes a host stall can
/// trigger, neither of which those tests are about.
#[cfg(feature = "tokio")]
fn without_tlpktdrop() -> srt_runtime::handshake_sm::HandshakeConfig {
    use srt_runtime::packet::HandshakeExtensionMessageFlags;
    use srt_runtime::packet::handshake::HS_MSG_FLAG_TLPKTDROP;
    let config = handshake_config();
    let flags = HandshakeExtensionMessageFlags::new(config.flags.get() & !HS_MSG_FLAG_TLPKTDROP);
    config.with_flags(flags)
}

#[cfg(feature = "tokio")]
mod io_support {
    use core::time::Duration;

    use broadcast_net::timeouts::Timeouts;
    use srt_runtime::io::{IoConfig, ListenerLimits, SrtSocketConfig};
    use srt_runtime::link::LinkCadence;

    /// Every bound is far above what a healthy exchange needs, so a host
    /// stalled by other work cannot turn a slow handshake or a slow read into
    /// a failure; a test whose subject is a timeout sets its own.
    pub const SRT_TIMEOUTS: Timeouts = Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(120))
        .with_handshake(Duration::from_secs(120))
        .with_read_idle(Duration::from_secs(120))
        .with_write(Duration::from_secs(120));

    pub const CADENCE: LinkCadence = LinkCadence {
        handshake_retransmit: Duration::from_millis(250),
        keepalive: Duration::from_secs(1),
        km_resend: Duration::from_millis(500),
        kmreq_min_interval: Duration::from_millis(100),
    };

    pub const LISTENER: ListenerLimits =
        ListenerLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_pending(1024)
            .with_pending_tick(Duration::from_millis(100))
            .with_cookie_key_rotation(Duration::from_secs(60))
            .with_recent_accept_ttl(Duration::from_secs(10));

    pub fn io_config() -> IoConfig {
        IoConfig::for_profile(broadcast_core::Profile::Headend)
            .with_max_datagram(1500)
            .with_timeouts(SRT_TIMEOUTS)
            .with_cadence(CADENCE)
            .with_listener(LISTENER)
            .with_arq(crate::ARQ_BOUNDS)
            .with_drift_sample_count(1000)
            .with_channels(srt_runtime::io::ChannelCapacities {
                rx: std::num::NonZeroUsize::new(4096).expect("non-zero"),
                unrouted: std::num::NonZeroUsize::new(1024).expect("non-zero"),
                send: std::num::NonZeroUsize::new(1024).expect("non-zero"),
                deliver: std::num::NonZeroUsize::new(4096).expect("non-zero"),
                accept: std::num::NonZeroUsize::new(64).expect("non-zero"),
            })
            .with_max_bw(srt_runtime::livecc::MaxBwConfig::Set(125_000_000))
            .with_close(srt_runtime::io::CloseTimings::for_profile(
                broadcast_core::Profile::Server,
            ))
    }

    /// Handshake retries span the whole I/O timeout: a loaded host cannot make
    /// the fixed twelve-retry test default give up before the caller's budget.
    pub fn patient_handshake() -> srt_runtime::handshake_sm::HandshakeConfig {
        let retries = SRT_TIMEOUTS.handshake.as_millis() / CADENCE.handshake_retransmit.as_millis();
        crate::handshake_config()
            .with_max_retries(u32::try_from(retries).expect("retry count fits"))
    }

    pub fn socket_config() -> SrtSocketConfig {
        SrtSocketConfig::new(
            crate::without_tlpktdrop(),
            io_config(),
            broadcast_net::net::UdpOptions::new(),
        )
    }
}
