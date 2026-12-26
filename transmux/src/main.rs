//! `transmux` binary entry point — the any-to-any media packager CLI (issue
//! #482).
//!
//! Thin `clap` front-end: parse [`Args`](transmux::cli::Args), call
//! [`transmux::cli::run`], report the detected container + chosen format to
//! stderr, and exit non-zero on error. All logic lives in
//! [`transmux::cli`] (built only under the `cli` feature).
//!
//! Follows the workspace CLI standard — see `docs/CLI-STANDARD.md`.

#[cfg(feature = "cli")]
fn main() -> std::process::ExitCode {
    use clap::Parser;
    use transmux::cli::Args;

    #[derive(Parser)]
    #[command(name = "transmux", version, about, long_about = None)]
    struct Cli {
        #[command(flatten)]
        args: Args,
        #[cfg(feature = "cenc")]
        #[command(flatten)]
        extra: transmux::cli::EncryptArgs,
    }

    broadcast_common::cli_pipe::quiet_on_closed_pipe();
    let cli = Cli::parse();
    #[cfg(feature = "cenc")]
    let outcome = transmux::cli::run_with(cli.args, cli.extra);
    #[cfg(not(feature = "cenc"))]
    let outcome = transmux::cli::run(cli.args);
    match outcome {
        Ok((container, format)) => {
            eprintln!("transmux: {container} → {format}");
            std::process::ExitCode::SUCCESS
        }
        Err(transmux::cli::CliError::Io(e)) if broadcast_common::cli_pipe::is_closed_pipe(&e) => {
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("transmux: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "cli"))]
fn main() {
    // The library is `no_std`; the binary requires the `cli` feature, so this
    // stub only exists to satisfy the `[[bin]]` target when the feature is off.
    eprintln!("transmux: build with `--features cli` to use the command-line packager");
}
