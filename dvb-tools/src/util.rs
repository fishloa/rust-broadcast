//! Shared helpers for `dvb-tools` subcommands.

use std::fs::File;
use std::num::NonZeroUsize;
use std::process::ExitCode;

use mpeg_ts::ts::TS_PACKET_SIZE;

/// Read granularity for streaming a capture: large enough to amortise the
/// syscall, small enough that memory stays flat on a multi-gigabyte capture
/// (r11-W-DT-4 — the old helper read the whole file, then built a second
/// full-size `Vec` of every packet).
pub(crate) const READ_CHUNK: NonZeroUsize = match NonZeroUsize::new(1 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride:
/// this program's choice of how a capture is framed.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::new(
    match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    },
    &mpeg_ts::resync::PacketStride::ALL,
    mpeg_ts::resync::Unlocked::KeepWindow,
);

/// Distinct section-gate keys the demux retains: this tool's chosen bound,
/// kept at the value the library used to impose.
pub(crate) const SI_GATE_CAPACITY: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(65_536) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };

/// Section-set keys the SDT collector retains: this tool's chosen bound, kept
/// at the value the library used to impose.
pub(crate) const MAX_PARTIAL_KEYS: usize = 256;

/// Limits of the EPG store: this tool's chosen bounds, kept at the values the
/// library used to impose.
pub(crate) const EPG_LIMITS: dvb_si::epg::EpgLimits = dvb_si::epg::EpgLimits {
    max_services: 1024,
    max_events_per_service: 8192,
    collector_max_logical_keys: 1024 * dvb_si::epg::EIT_LOGICAL_KEYS_PER_SERVICE,
};

/// Open `path`. On `Err`, prints to stderr and returns `Err`.
pub(crate) fn open_file(path: &str, tool: &str) -> Result<File, ExitCode> {
    match File::open(path) {
        Ok(f) => Ok(f),
        Err(e) => {
            eprintln!("{tool}: {path}: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Streams every aligned 188-byte packet of a capture through
/// [`mpeg_ts::reader::PacketReader`] (resynchronising, 188/192/204-byte
/// strides) and adds only this tool's stderr and exit-code mapping.
///
/// An I/O error mid-file ends the iteration; call [`finish`](Self::finish)
/// after the loop to report it (and exit non-zero) rather than silently
/// treating a truncated read as a clean end of file.
pub(crate) struct PacketReader {
    packets: mpeg_ts::reader::PacketReader<File>,
    path: String,
    tool: &'static str,
    error: Option<std::io::Error>,
}

impl PacketReader {
    /// Open `path` for streaming. On `Err`, prints to stderr.
    pub(crate) fn open(path: &str, tool: &'static str) -> Result<Self, ExitCode> {
        Ok(Self {
            packets: mpeg_ts::reader::PacketReader::new(open_file(path, tool)?, READ_CHUNK, RESYNC),
            path: path.to_owned(),
            tool,
            error: None,
        })
    }

    /// Report a read error that ended the iteration early: prints it and
    /// returns `Err(FAILURE)`. `Ok(())` after a clean end of file.
    pub(crate) fn finish(&mut self) -> Result<(), ExitCode> {
        match self.error.take() {
            Some(e) => {
                eprintln!("{}: {}: {e}", self.tool, self.path);
                Err(ExitCode::FAILURE)
            }
            None => Ok(()),
        }
    }
}

impl Iterator for PacketReader {
    type Item = [u8; TS_PACKET_SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        match self.packets.next()? {
            Ok(packet) => Some(packet),
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }
}
