use std::io::Cursor;

use broadcast_core::stage::Stage;
use transmux::cli::{
    CliResult, Emit, Opts, detect_container, run_forward, run_seekable, run_seekable_with,
};
use transmux::mux_stage::MuxInput;

/// The whole output of a [`run_bytes`] run, held in memory.
#[derive(Debug)]
#[non_exhaustive]
pub enum Output {
    /// A single binary artifact (CMAF, TS, progressive MP4).
    Bytes(Vec<u8>),
    /// A text manifest plus its referenced `(file_name, bytes)` segments.
    Manifest {
        text: String,
        segments: Vec<(String, Vec<u8>)>,
    },
}

#[derive(Default)]
struct MemoryEmit {
    main: Vec<u8>,
    side: Vec<(String, Vec<u8>)>,
    text: Option<String>,
}

impl MemoryEmit {
    fn output(self) -> Output {
        match self.text {
            Some(text) => Output::Manifest {
                text,
                segments: self.side,
            },
            None => Output::Bytes(self.main),
        }
    }
}

impl Emit for MemoryEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        self.main.extend_from_slice(bytes);
        Ok(())
    }

    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()> {
        let start = usize::try_from(offset).map_err(|_| {
            transmux::Error::InvalidInput("progressive: offset exceeds the address space")
        })?;
        let end = start
            .checked_add(bytes.len())
            .ok_or(transmux::Error::InvalidInput(
                "progressive: write overflows the address space",
            ))?;
        if self.main.len() < end {
            self.main.resize(end, 0);
        }
        self.main
            .get_mut(start..end)
            .ok_or(transmux::Error::InvalidInput(
                "progressive: write outside the file",
            ))?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()> {
        self.side.push((name.to_string(), bytes.to_vec()));
        Ok(())
    }

    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()> {
        if let Some(entry) = self.side.iter_mut().find(|(name, _)| name == from) {
            entry.0 = to.to_string();
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> CliResult<()> {
        self.text = Some(text.to_string());
        Ok(())
    }

    fn seekable(&self) -> bool {
        true
    }
}

/// Demux, interleave and mux `input` (container autodetected) into
/// `opts.format`, collecting the whole output: a bridge over
/// [`transmux::cli::run_seekable`] for tests.
///
/// # Errors
/// As [`transmux::cli::run_seekable`].
pub fn run_bytes(input: &[u8], opts: &Opts) -> CliResult<Output> {
    let container = detect_container(input)?;
    let mut cursor = Cursor::new(input);
    let mut emit = MemoryEmit::default();
    run_seekable(
        &mut cursor,
        container,
        u64::try_from(input.len()).ok(),
        opts,
        &mut emit,
    )?;
    Ok(emit.output())
}

/// [`run_bytes`] over [`transmux::cli::run_forward`]: the input is read once,
/// front to back, as standard input is.
///
/// # Errors
/// As [`transmux::cli::run_forward`].
pub fn run_bytes_forward(input: &[u8], opts: &Opts) -> CliResult<Output> {
    let container = detect_container(input)?;
    let mut cursor = Cursor::new(input);
    let mut emit = MemoryEmit::default();
    run_forward(&mut cursor, container, opts, &mut emit)?;
    Ok(emit.output())
}

/// [`run_bytes`] with `transform` between the demuxer and the mux stage, over
/// [`transmux::cli::run_seekable_with`].
///
/// # Errors
/// As [`transmux::cli::run_seekable_with`].
pub fn run_bytes_with<T>(
    input: &[u8],
    opts: &Opts,
    transform: T,
    hold_limit: u64,
) -> CliResult<Output>
where
    T: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = transmux::Error>,
{
    let container = detect_container(input)?;
    let mut cursor = Cursor::new(input);
    let mut emit = MemoryEmit::default();
    run_seekable_with(
        &mut cursor,
        container,
        u64::try_from(input.len()).ok(),
        opts,
        &mut emit,
        transform,
        hold_limit,
    )?;
    Ok(emit.output())
}
