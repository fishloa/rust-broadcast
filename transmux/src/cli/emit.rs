use super::*;

/// Where a run's output goes as it arrives.
///
/// A run never holds its output: each chunk is handed to the sink as the mux
/// stage produces it, so a sink that writes to a file, a socket or a hasher
/// keeps the run's memory independent of the output size. A sink that collects
/// everything (a test bridge) pays that memory itself.
pub trait Emit {
    /// Append to the single binary output stream.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn append(&mut self, bytes: &[u8]) -> CliResult<()>;
    /// Write at an absolute byte offset (progressive MP4 only, and only when
    /// [`Emit::seekable`] is true).
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()>;
    /// Write a named file beside the main output (a segment or init file).
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()>;
    /// Move a file written with [`Emit::side`] to a path beside the main
    /// output (`to` may name subdirectories), for a writer that learns a
    /// file's final path only after the file was written.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()>;
    /// Write the run's text manifest.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn text(&mut self, text: &str) -> CliResult<()>;
    /// Whether [`Emit::patch`] can work here; a progressive MP4 run is refused
    /// with [`CliError::ProgressiveNeedsSeekableOutput`] when it cannot.
    fn seekable(&self) -> bool;
}

/// A file [`Emit`]: the main artifact at `main_path`, side files in its parent
/// directory.
pub(crate) struct FileEmit {
    main_path: PathBuf,
    dir: PathBuf,
    main: Option<File>,
}

impl FileEmit {
    pub(crate) fn new(path: &Path) -> Self {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Self {
            main_path: path.to_path_buf(),
            dir,
            main: None,
        }
    }

    fn ensure_dir(&self) -> CliResult<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }

    fn main(&mut self) -> CliResult<&mut File> {
        if self.main.is_none() {
            self.ensure_dir()?;
            self.main = Some(File::create(&self.main_path)?);
        }
        self.main
            .as_mut()
            .ok_or_else(|| CliError::Io(std::io::Error::other("output file not opened")))
    }
}

impl Emit for FileEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        let file = self.main()?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(bytes)?;
        Ok(())
    }

    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()> {
        let file = self.main()?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        Ok(())
    }

    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()> {
        self.ensure_dir()?;
        std::fs::write(self.dir.join(name), bytes)?;
        Ok(())
    }

    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()> {
        let target = self.dir.join(to);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(self.dir.join(from), target)?;
        Ok(())
    }

    fn text(&mut self, text: &str) -> CliResult<()> {
        self.ensure_dir()?;
        std::fs::write(&self.main_path, text)?;
        Ok(())
    }

    fn seekable(&self) -> bool {
        true
    }
}

/// Standard-output [`Emit`]: appends only.
pub(crate) struct StdoutEmit {
    out: std::io::Stdout,
}

impl StdoutEmit {
    pub(crate) fn new() -> Self {
        Self {
            out: std::io::stdout(),
        }
    }
}

impl Emit for StdoutEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        self.out.write_all(bytes)?;
        self.out.flush()?;
        Ok(())
    }

    fn patch(&mut self, _offset: u64, _bytes: &[u8]) -> CliResult<()> {
        Err(CliError::ProgressiveNeedsSeekableOutput)
    }

    fn side(&mut self, _name: &str, _bytes: &[u8]) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn rename_side(&mut self, _from: &str, _to: &str) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn text(&mut self, _text: &str) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn seekable(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// The mux stage and its output sinks
// ---------------------------------------------------------------------------
