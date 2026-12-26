//! `dvb-tools`: a command-line DVB transport-stream analyzer over the
//! rust-broadcast crates. It is a std-only binary crate with no library API:
//! point it at a `.ts` capture (or a raw `.t2mi` file) and it decodes the
//! Service Information the stream carries (ETSI EN 300 468 through `dvb-si`),
//! reports the PID table of ITU-T H.222.0 / ISO/IEC 13818-1 (through `mpeg-ts`)
//! and dumps T2-MI packets or recovers the inner transport stream (ETSI
//! TS 102 773 through `dvb-t2mi`). Every subcommand streams the capture in
//! bounded memory. It does not monitor live streams, check TR 101 290
//! conformance (see `dvb-conformance`) or repair streams (see `ts-fix`).
//!
//! # Quickstart
//!
//! From the repository root, with the committed fixtures:
//!
//! ```text
//! cargo run -p dvb-tools --locked -- dump fixtures/ts/m6-single.ts
//! cargo run -p dvb-tools --locked -- services fixtures/ts/tnt-5w-12732v-isi6-10s.ts
//! cargo run -p dvb-tools --locked -- pids fixtures/ts/m6-single.ts
//! ```
//!
//! # How do I...
//!
//! - Decode every PSI/SI section with its descriptor loops: `dvb-tools dump
//!   <FILE>`; add `--json` for each table as pretty JSON.
//! - Read a capture with 204-byte packets: `dump` accepts 188- or 204-byte
//!   packet files.
//! - List services with their logical channel numbers: `dvb-tools services
//!   <FILE>` (SDT plus NIT/LCN tree, service type and running status).
//! - See the EIT schedule: `dvb-tools epg <FILE>`; add `--json` for machine
//!   output.
//! - See which PIDs carry the bandwidth: `dvb-tools pids <FILE>` (packets and
//!   share per PID, PCR-derived bitrate, `n/a` when at most one PCR is seen).
//! - Dump T2-MI packets: `dvb-tools t2mi <FILE> --pid 0x0040`; the default PID
//!   is `0x0006`.
//! - Read a bare T2-MI byte stream: `dvb-tools t2mi <FILE> --pid raw`.
//! - Extract the inner transport stream and analyse its SI: `dvb-tools t2mi
//!   <FILE> --pid 0x0040 --inner > inner.ts`, then `dvb-tools dump inner.ts`.
//! - Pick one PLP of a multi-PLP T2-MI capture: add `--plp N` to `--inner`.
//!   Without it a regular file with more than one PLP exits non-zero and lists
//!   the PLPs; a pipe stops at the second PLP it sees.
//!
//! # Subcommands
//!
//! ```text
//! dvb-tools dump     <FILE> [--json]
//! dvb-tools services <FILE>
//! dvb-tools epg      <FILE> [--json]
//! dvb-tools pids     <FILE>
//! dvb-tools t2mi     <FILE> [--pid 0xNNN|raw] [--inner] [--plp N]
//! ```
//!
//! # Feature flags
//!
//! None: the crate is a std-only binary with no optional features.
//!
//! # Spec citations
//!
//! ETSI EN 300 468 (SI tables and descriptors, through `dvb-si`); NorDig
//! Unified IRD logical channel number descriptors; ITU-T H.222.0 / ISO/IEC
//! 13818-1 (PSI, PCR); ETSI TS 102 773 (T2-MI, through `dvb-t2mi`). The CLI
//! follows the workspace standard in `docs/CLI-STANDARD.md`: `clap` derive,
//! named flags, auto `--help`/`--version`.
#![deny(missing_docs)]

mod content;
mod dump;
mod epg;
mod pids;
mod services;
mod t2mi;
mod util;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Command-line DVB stream analyzer over the rust-broadcast crates.
#[derive(Parser)]
#[command(name = "dvb-tools", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// SI section dump — decodes PMT/SDT/NIT descriptor loops (incl. NorDig/EACEM LCN).
    Dump {
        /// Input transport-stream file (188- or 204-byte packets).
        file: String,
        /// Emit each decoded table as pretty JSON instead of a summary line.
        #[arg(long)]
        json: bool,
    },
    /// SDT + NIT/LCN service tree.
    Services {
        /// Input transport-stream file.
        file: String,
    },
    /// EIT schedule.
    Epg {
        /// Input transport-stream file.
        file: String,
        /// Emit events as JSON.
        #[arg(long)]
        json: bool,
    },
    /// PID table + bitrate.
    Pids {
        /// Input transport-stream file.
        file: String,
    },
    /// T2-MI dump, or inner-TS extraction with `--inner`.
    T2mi {
        /// Input file (`.t2mi` raw, or a `.ts` carrying T2-MI).
        file: String,
        /// T2-MI source PID (`0x`-hex or decimal), or `raw` for a bare T2-MI
        /// byte stream. Defaults to 0x0006.
        #[arg(long)]
        pid: Option<String>,
        /// Recover and write the inner MPEG-TS to stdout (pipe to `dump`).
        #[arg(long)]
        inner: bool,
        /// With `--inner`, keep only this PLP.
        #[arg(long)]
        plp: Option<u8>,
    },
}

fn main() -> ExitCode {
    broadcast_common::cli_pipe::quiet_on_closed_pipe();
    match Cli::parse().command {
        Command::Dump { file, json } => dump::run(&file, json),
        Command::Services { file } => services::run(&file),
        Command::Epg { file, json } => epg::run(&file, json),
        Command::Pids { file } => pids::run(&file),
        Command::T2mi {
            file,
            pid,
            inner,
            plp,
        } => t2mi::run(&file, pid.as_deref(), inner, plp),
    }
}
