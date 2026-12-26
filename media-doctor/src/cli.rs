//! CLI subcommands and entry-point (feature `cli`).

use std::num::NonZeroU32;
use std::time::Duration;

/// `media-doctor check-hls` — run HLS playlist validation.
#[derive(clap::Parser, Debug)]
pub struct CheckHlsArgs {
    /// Input HLS playlist file (.m3u8).
    #[arg(short = 'i', long = "input")]
    pub input: String,

    /// Emit JSON report on stdout instead of human text.
    #[arg(long = "json")]
    pub json: bool,

    /// Findings kept in the report; further findings of a rule are counted
    /// and summarised instead of listed.
    #[arg(long = "max-findings", value_name = "N", default_value_t = DEFAULT_MAX_FINDINGS)]
    pub max_findings: usize,

    /// Exit with status 1 when the report holds a warning too, not only an
    /// error.
    #[arg(long = "warnings-as-errors")]
    pub warnings_as_errors: bool,
}

/// `media-doctor check-dash` — run DASH MPD validation.
#[derive(clap::Parser, Debug)]
pub struct CheckDashArgs {
    /// Input DASH MPD file (.mpd).
    #[arg(short = 'i', long = "input")]
    pub input: String,

    /// Emit JSON report on stdout instead of human text.
    #[arg(long = "json")]
    pub json: bool,

    /// Findings kept in the report; further findings of a rule are counted
    /// and summarised instead of listed.
    #[arg(long = "max-findings", value_name = "N", default_value_t = DEFAULT_MAX_FINDINGS)]
    pub max_findings: usize,

    /// Exit with status 1 when the report holds a warning too, not only an
    /// error.
    #[arg(long = "warnings-as-errors")]
    pub warnings_as_errors: bool,
}

/// `media-doctor check` — run diagnostics against a TS file.
#[derive(clap::Parser, Debug)]
pub struct CheckArgs {
    /// Input Transport Stream file.
    #[arg(short = 'i', long = "input")]
    pub input: String,

    /// Emit JSON report on stdout instead of human text.
    #[arg(long = "json")]
    pub json: bool,

    /// Decode each data-track sample through a compiled-in payload plug-in,
    /// printing the values per sample (repeatable). An unknown name is a usage
    /// error listing the plug-ins this build carries; with `--json` the
    /// decoded values go to stderr so the report on stdout stays valid JSON.
    #[arg(long = "plugin", value_name = "NAME")]
    pub plugin: Vec<String>,

    /// Findings kept in the report; further findings of a rule are counted
    /// and summarised (first packet, last packet, count) instead of listed.
    #[arg(long = "max-findings", value_name = "N", default_value_t = DEFAULT_MAX_FINDINGS)]
    pub max_findings: usize,

    /// Exit with status 1 when the report holds a warning too, not only an
    /// error.
    #[arg(long = "warnings-as-errors")]
    pub warnings_as_errors: bool,
}

/// The `check` report's default finding cap.
pub const DEFAULT_MAX_FINDINGS: usize = 10_000;

/// `media-doctor watch` — continuously ingest a live UDP MPEG-TS feed and
/// expose Prometheus metrics (issue #665). **UDP only** in this release: SRT
/// ingest (`srt-runtime`) is a follow-up, not yet implemented.
#[derive(clap::Parser, Debug)]
pub struct WatchArgs {
    /// UDP address to listen on for raw MPEG-TS, e.g. `0.0.0.0:5000` for
    /// unicast or `239.1.1.1:5000` for multicast (auto-joins the multicast
    /// group when the address is in the IPv4 or IPv6 multicast range).
    #[arg(long = "udp")]
    pub udp: String,

    /// HTTP address to serve Prometheus metrics on (`GET /metrics`).
    #[arg(long = "metrics-addr", default_value = "127.0.0.1:9090")]
    pub metrics_addr: String,

    /// Maximum metrics connections served concurrently, at least 1. A
    /// connection beyond this is closed immediately at accept, so a flood of
    /// idle clients cannot exhaust the process's tasks or file descriptors;
    /// 0 (which would refuse every scrape while the server runs) is rejected.
    /// Absent, the `Headend` preset's cap is used.
    #[arg(
        long = "metrics-max-conns",
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    pub metrics_max_conns: Option<usize>,

    /// Total time a metrics connection may take, from accept to response
    /// written, before it is dropped (milliseconds). A *total* deadline, not
    /// a per-read timeout: a peer that dribbles one byte at a time cannot
    /// hold a connection open indefinitely. Absent, the `Headend` preset's
    /// deadline is used.
    #[arg(long = "metrics-io-timeout-ms", value_parser = parse_timeout_ms)]
    pub metrics_io_timeout: Option<Duration>,

    /// Requested `SO_RCVBUF` for the UDP socket, in bytes (the kernel may cap
    /// it; a warning is printed when it grants less than requested). Must be
    /// at least 1.
    #[arg(long = "udp-rcvbuf")]
    pub udp_rcvbuf: Option<NonZeroU32>,

    /// Set `SO_REUSEADDR` on the UDP socket (lets several probes share a
    /// multicast port).
    #[arg(long = "udp-reuse-addr")]
    pub udp_reuse_addr: bool,

    /// Interface for the multicast join: an IPv4 address (IPv4 groups) or an
    /// interface index (IPv6 groups).
    #[arg(long = "udp-interface")]
    pub udp_interface: Option<String>,

    /// Local Media Playlist re-read while `watch` runs, including while no
    /// datagrams arrive. Successive reloads of this file are fed to the
    /// cross-reload HLS rules; findings land in the bounded report and the
    /// metrics exposition.
    #[arg(long = "hls-reload")]
    pub hls_reload: Option<String>,

    /// Interval between local Media Playlist re-reads, in milliseconds. Must
    /// be at least 1; absent, the CLI's documented default is 10 000 ms (10
    /// s). The library has no reload-interval preset: the caller owns this
    /// value.
    #[arg(long = "hls-reload-interval-ms", value_parser = parse_timeout_ms)]
    pub hls_reload_interval: Option<Duration>,
}

impl WatchArgs {
    /// The UDP socket settings from `--udp-rcvbuf`, `--udp-reuse-addr` and
    /// `--udp-interface`.
    ///
    /// # Errors
    ///
    /// [`broadcast_net::net::InterfaceError`] when `--udp-interface` is
    /// neither an IPv4 address nor an interface index; the binary renders it
    /// next to the flag name.
    pub fn udp_config(
        &self,
    ) -> Result<broadcast_net::net::UdpOptions, broadcast_net::net::InterfaceError> {
        use broadcast_net::net::MulticastInterface;
        let interface = self
            .udp_interface
            .as_deref()
            .map(MulticastInterface::parse)
            .transpose()?;
        Ok(crate::udp::udp_options(
            self.udp_rcvbuf,
            self.udp_reuse_addr,
            interface,
        ))
    }
}

/// Parse a `--metrics-io-timeout-ms` value as a whole number of milliseconds.
///
/// Zero is rejected: it would drop every metrics connection the moment it is
/// accepted, leaving the endpoint up and permanently unusable.
fn parse_timeout_ms(text: &str) -> Result<Duration, String> {
    let millis = text
        .parse::<u64>()
        .map_err(|_| format!("`{text}` is not a whole number of milliseconds"))?;
    if millis == 0 {
        return Err("`0` is not a usable timeout; use at least 1 ms".to_string());
    }
    Ok(Duration::from_millis(millis))
}

/// Top-level CLI.
#[derive(clap::Parser, Debug)]
#[command(
    name = "media-doctor",
    version,
    about = "DVB/MPEG-TS diagnostics harness"
)]
#[non_exhaustive]
pub enum Cli {
    /// Run diagnostic checks against a Transport Stream.
    Check(CheckArgs),
    /// Validate an HLS playlist (.m3u8).
    CheckHls(CheckHlsArgs),
    /// Validate a DASH MPD (.mpd).
    CheckDash(CheckDashArgs),
    /// Continuously ingest a live UDP MPEG-TS feed, serving Prometheus metrics.
    Watch(WatchArgs),
}
