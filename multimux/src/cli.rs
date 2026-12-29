//! CLI for the `multimux` multi-input (RTSP/RTP, SRT, TS-UDP, TS-HTTP,
//! HLS-pull, DASH-pull, Smooth-pull, RTMP, file, WHIP), multi-output
//! (LL-HLS/DASH/LL-DASH/Smooth/TS-HLS/DVR + WHEP + SRT/RTMP/RTSP push) just-in-time
//! repackaging HTTP origin and relay/gateway.
//!
//! This binary's own flags reach only a slice of that: the single-route
//! quick start (`--rtsp` + `--name`) accepts RTSP input only, and
//! `--outputs` accepts only `llhls`/`dash` (plus the `--dash`/`--srt-push`/
//! `--rtmp-push`/`--rtsp-push` shorthands). Every other input kind, LL-DASH,
//! Smooth, TS-HLS, and DVR are reachable only via `--config` (a JSON file
//! describing one or more routes — any input, any output(s), optional
//! shared output auth). Push outputs (`--srt-push`, `--rtmp-push`,
//! `--rtsp-push`) relay the ingested media to downstream servers in addition
//! to serving HTTP outputs. See `multimux`'s README for the served endpoint
//! table, config schema, and scope.
//!
//! # Example
//!
//! ```bash
//! multimux --rtsp rtsp://cam.local/stream --name cam1
//! multimux --rtsp rtsp://cam.local/stream --name cam1 --srt-push srt://relay:9000
//! multimux --config routes.json
//! ```

use std::path::PathBuf;

use crate::config::{Config, InputSpec, Route};
use crate::output::OutputKind;
use crate::{ConfigField, MultimuxError, Result};
use clap::Parser;

#[derive(Parser)]
#[command(
    name = "multimux",
    version,
    about = "Just-in-time repackaging HTTP origin: RTSP quick start via flags, or any-input/any-output via --config",
    long_about = "Runs one or more ingest routes and serves LL-HLS (RFC 8216bis), DASH, \
                  or low-latency DASH from an in-process HTTP origin.\n\
                  This binary's flags reach a single RTSP-sourced route: --rtsp + --name, \
                  with --outputs/--dash selecting llhls/dash and --srt-push/--rtmp-push/ \
                  --rtsp-push adding push outputs.\n\
                  For every other input (RTP, SRT, TS-over-UDP, TS-over-HTTP, HLS-pull, \
                  DASH-pull, Smooth-pull, RTMP) and every other output (LL-DASH, Smooth, \
                  TS-HLS, DVR), point it at a JSON config file (--config) describing one \
                  or more routes (any input, any output(s))."
)]
struct Cli {
    /// JSON config file describing routes + segmentation/window/bind parameters.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["rtsp", "name"])]
    config: Option<PathBuf>,

    /// Single-route quick start: RTSP source URL to pull (requires --name).
    #[arg(long, value_name = "URL", requires = "name")]
    rtsp: Option<String>,

    /// Single-route quick start: served stream name, i.e. the URL path
    /// segment (requires --rtsp).
    #[arg(long, value_name = "NAME", requires = "rtsp")]
    name: Option<String>,

    /// `host:port` the HTTP origin binds.
    #[arg(long, value_name = "ADDR", default_value_t = Config::default().bind)]
    bind: String,

    /// Target full-segment duration, in seconds.
    #[arg(long, value_name = "SECS", default_value_t = Config::default().target_duration.as_secs())]
    target_duration: u64,

    /// LL-HLS part target, in milliseconds.
    #[arg(long, value_name = "MS", default_value_t = u32::try_from(Config::default().part_target.as_millis()).unwrap_or(u32::MAX))]
    part_ms: u32,

    /// Rolling window depth: full segments retained in RAM.
    #[arg(long, value_name = "N", default_value_t = Config::default().window_segments)]
    window: usize,

    /// Single-route quick start: which delivery protocol(s) to serve the
    /// ingested stream as, comma-separated (`llhls`, `dash`) — issue #663 P4:
    /// one ingest, many outputs. Ignored when `--config` is used (a config
    /// file sets `outputs` per route; see `multimux::config::Route::outputs`).
    #[arg(
        long,
        value_name = "LIST",
        value_delimiter = ',',
        default_value = "llhls",
        conflicts_with = "dash"
    )]
    outputs: Vec<String>,

    /// Single-route quick start shorthand for `--outputs llhls,dash` (serve
    /// LL-HLS *and* DASH from the same ingest).
    #[arg(long)]
    dash: bool,

    /// Push to a remote SRT Listener (Caller mode). Repeatable.
    #[arg(long, value_name = "URL")]
    srt_push: Vec<String>,

    /// Push to a remote RTMP server (client publish). Repeatable.
    #[arg(long, value_name = "URL")]
    rtmp_push: Vec<String>,

    /// Push to a remote RTSP server (ANNOUNCE/RECORD), over TLS for `rtsps://`. Repeatable.
    #[arg(long, value_name = "URL")]
    rtsp_push: Vec<String>,

    /// Push MPEG-2 TS to a UDP destination (raw TS in `udp://host:port`, RFC
    /// 2250 RTP in `rtp://host:port`). Repeatable.
    #[arg(long, value_name = "URL")]
    udp_push: Vec<String>,
}

/// Parse `--outputs`'s comma-separated tokens into [`OutputKind`]s (or
/// resolve the `--dash` shorthand to `[llhls, dash]`) — the CLI's own
/// mapping of the wire tokens `multimux::config`'s serde `OutputKind` already
/// accepts in a JSON config's `outputs` array, kept in sync with those exact
/// token spellings (`"llhls"`/`"dash"`) rather than re-deriving them.
fn parse_outputs(cli: &Cli) -> Result<Vec<OutputKind>> {
    let mut out = if cli.dash {
        vec![OutputKind::LlHls, OutputKind::Dash]
    } else {
        cli.outputs
            .iter()
            .map(|s| match s.trim() {
                "llhls" => Ok(OutputKind::LlHls),
                "dash" => Ok(OutputKind::Dash),
                other => Err(MultimuxError::config_invalid(
                    ConfigField::Outputs,
                    format!("unknown output kind {other:?} (expected llhls or dash)"),
                )),
            })
            .collect::<Result<Vec<_>>>()?
    };
    for url in &cli.srt_push {
        out.push(OutputKind::SrtPush {
            encryption: Default::default(),
            socket: crate::config::UdpSocketSpec::default(),
            url: url.clone(),
            format: None,
            reconnect: None,
        });
    }
    for url in &cli.rtmp_push {
        out.push(OutputKind::RtmpPush {
            tls: Default::default(),
            url: url.clone(),
            format: None,
            reconnect: None,
        });
    }
    for url in &cli.rtsp_push {
        out.push(OutputKind::RtspPush {
            url: url.clone(),
            format: None,
            reconnect: None,
            pacer: None,
            tls: Default::default(),
        });
    }
    for url in &cli.udp_push {
        out.push(OutputKind::UdpPush {
            socket: crate::config::UdpSocketSpec::default(),
            url: url.clone(),
            format: None,
            reconnect: None,
            datagram_packets: None,
            pacer: None,
        });
    }
    Ok(out)
}

/// Build a [`Config`] from the parsed CLI: `--config <FILE>` if given,
/// otherwise the single-route quick start built from `--rtsp`/`--name` plus
/// the bind/timing/window flags.
fn build_config(cli: Cli) -> Result<Config> {
    if let Some(path) = cli.config {
        return Config::from_json_file(&path);
    }
    // Computed before any field of `cli` is moved out below (a shared
    // reference to the whole struct is only valid pre-move).
    let outputs = parse_outputs(&cli)?;
    let rtsp_url = cli.rtsp.ok_or_else(|| {
        MultimuxError::config_invalid(
            ConfigField::Rtsp,
            "either --config <FILE> or --rtsp <URL> --name <NAME> is required",
        )
    })?;
    // clap's `requires = "name"` on `--rtsp` guarantees `cli.name` is present
    // whenever `cli.rtsp` is.
    let name = cli
        .name
        .expect("clap requires --name whenever --rtsp is given");

    let config = Config::default()
        .with_bind(cli.bind)
        .with_target_duration(std::time::Duration::from_secs(cli.target_duration))
        .with_part_target(std::time::Duration::from_millis(u64::from(cli.part_ms)))
        .with_window_segments(cli.window)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name,
            input: InputSpec::Rtsp {
                url: rtsp_url,
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            outputs,
            dvr: Default::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }]);
    config.validate()?;
    Ok(config)
}

/// Initializes the process-wide `tracing` subscriber: human-readable output
/// on stderr, filtered by `RUST_LOG` (`EnvFilter` syntax, e.g.
/// `RUST_LOG=multimux=debug`), defaulting to `info` when unset. Only the
/// binary does this — the `multimux` library only ever emits `tracing`
/// events, never installs a subscriber itself, so it composes into whatever
/// host process embeds it.
fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
}

/// The program: parses the command line, runs the origin until it is told to stop.
#[tokio::main]
pub async fn main() {
    broadcast_common::cli_pipe::quiet_on_closed_pipe();
    init_tracing();
    if let Err(e) = run().await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    // `--config <FILE>` goes through `ServeRequest::from_json_file` (rather
    // than `build_config`) so the process remembers its own config path: if
    // the file's `admin` field enables the runtime admin API (issue #749),
    // `POST /admin/reload` needs that path to re-read the file. The
    // quick-start (`--rtsp`/`--name`) path never has a file to remember.
    let request = match cli.config.clone() {
        Some(path) => crate::ServeRequest::from_json_file(path)?,
        None => crate::ServeRequest::new(build_config(cli)?),
    };
    crate::Server::new(request).serve().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn quick_start_flags_build_a_single_route_config() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        assert_eq!(cfg.routes[0].name, "cam1");
        match &cfg.routes[0].input {
            InputSpec::Rtsp { url, .. } => assert_eq!(url, "rtsp://cam.local/stream"),
            other => panic!("expected InputSpec::Rtsp, got {other:?}"),
        }
    }

    /// Quick start with no `--outputs`/`--dash` defaults to LL-HLS only —
    /// matches `Route::outputs`'s own default, so an existing invocation's
    /// behaviour is unchanged (issue #663 P4).
    #[test]
    fn quick_start_defaults_to_llhls_only() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
        ]);
        let cfg = build_config(cli).unwrap();
        // `OutputKind` no longer derives `PartialEq` (its `Custom` variant
        // carries a `serde_json::Value`), so compare by `name()`.
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls"]
        );
    }

    /// `--dash` is the shorthand for "both outputs from the same ingest".
    #[test]
    fn dash_flag_selects_llhls_and_dash() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--dash",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls", "dash"]
        );
    }

    /// `--outputs llhls,dash` is the explicit spelling of the same thing.
    #[test]
    fn outputs_flag_parses_comma_separated_list() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--outputs",
            "llhls,dash",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls", "dash"]
        );
    }

    /// An unknown `--outputs` token is a config error, not a silent no-op.
    #[test]
    fn outputs_flag_rejects_unknown_token() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--outputs",
            "lldash",
        ]);
        assert!(matches!(
            build_config(cli),
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::Outputs,
                ..
            })
        ));
    }

    #[test]
    fn srt_push_flag_adds_push_output() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--srt-push",
            "srt://relay:9000",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls", "srt_push"]
        );
    }

    #[test]
    fn udp_push_flag_adds_a_udp_push_output() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--udp-push",
            "rtp://239.0.0.1:5004",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls", "udp_push"]
        );
        assert!(matches!(
            &cfg.routes[0].outputs[1],
            OutputKind::UdpPush { url, .. } if url == "rtp://239.0.0.1:5004"
        ));
    }

    #[test]
    fn multiple_push_flags_accumulate() {
        let cli = Cli::parse_from([
            "multimux",
            "--rtsp",
            "rtsp://cam.local/stream",
            "--name",
            "cam1",
            "--srt-push",
            "srt://relay:9000",
            "--rtmp-push",
            "rtmp://cdn/live/key",
            "--rtsp-push",
            "rtsp://dest/stream",
        ]);
        let cfg = build_config(cli).unwrap();
        assert_eq!(
            cfg.routes[0]
                .outputs
                .iter()
                .map(OutputKind::name)
                .collect::<Vec<_>>(),
            vec!["llhls", "srt_push", "rtmp_push", "rtsp_push"]
        );
    }

    /// A config file written before the DVR recorder policy fields existed
    /// keeps working: each field takes the value the library used to choose.
    #[test]
    fn a_config_file_without_the_recorder_policy_fields_keeps_the_former_values() {
        let path_scratch = test_fixtures::process::scratch_dir("multimux-program-dvr-defaults");
        let path = path_scratch.join("file.json");
        std::fs::write(
            &path,
            r#"{
              "routes": [{
                "name": "rec",
                "input": { "type": "rtsp", "url": "rtsp://cam.local/stream" },
                "dvr": { "enabled": true, "archive_root": "/var/archive", "retention_periods": 4 }
              }]
            }"#,
        )
        .expect("write config");
        let cli = Cli::parse_from(["multimux", "--config", path.to_str().expect("utf-8 path")]);
        let config = build_config(cli);
        let _ = std::fs::remove_file(&path);
        let dvr = &config.expect("config").routes[0].dvr;
        assert_eq!(dvr.store_retries, 3);
        assert_eq!(dvr.index_cache_entries, 4096);
        assert_eq!(dvr.index_cache_segments, 65_536);
        assert_eq!(dvr.lock_retry_first_ms, 250);
        assert_eq!(dvr.lock_retry_max_ms, 30_000);
        assert_eq!(dvr.final_poll_attempts, 2);
        assert_eq!(dvr.catchup_concurrent_scans, 4);
    }

    #[test]
    fn cli_definition_is_valid() {
        // Guards against a malformed clap derive (conflicts/requires wiring).
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
