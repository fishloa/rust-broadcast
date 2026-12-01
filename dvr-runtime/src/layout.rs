//! The archive's file layout: one directory per archive, one media file and
//! one playlist per period.
//!
//! ```text
//! <archive_root>/<archive_name>/
//!   pN.m4s | pN.ts   period media file
//!   pN.m3u8          period playlist (the index)
//!   .pN.m3u8.tmp     transient during playlist creation
//! ```

use std::path::{Path, PathBuf};

use crate::{ArchiveContainer, ArchiveName, ConfigError, MAX_ARCHIVE_NAME_LEN, PeriodNum};

/// The advisory lock file one recorder holds on the archive directory. It is
/// not an archive file: [`classify`] never matches it.
pub const LOCK_FILE_NAME: &str = ".lock";

/// One file the archive holds. Period numbers are decimal and unpadded, so a
/// name classifies back to exactly one kind and period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ArchiveFile {
    /// `pN.m4s` / `pN.ts` — the period's media file.
    Media(PeriodNum),
    /// `pN.m3u8` — the period's playlist.
    Playlist(PeriodNum),
}

impl ArchiveFile {
    /// The period this file belongs to.
    #[must_use]
    pub fn period(&self) -> PeriodNum {
        match self {
            Self::Media(period) | Self::Playlist(period) => *period,
        }
    }
}

/// The directory one archive lives in: `<root>/<name>/`.
#[must_use]
pub fn route_dir(root: &Path, name: &ArchiveName) -> PathBuf {
    root.join(name.as_str())
}

/// The period's media file name (`pN.m4s` / `pN.ts`).
#[must_use]
pub fn media_file_name(period: PeriodNum, container: ArchiveContainer) -> String {
    format!("p{}{}", period.value(), container.ext())
}

/// The period's playlist name (`pN.m3u8`).
#[must_use]
pub fn playlist_file_name(period: PeriodNum) -> String {
    format!("p{}.m3u8", period.value())
}

/// The temporary file a playlist is written through.
#[must_use]
pub fn playlist_tmp_name(period: PeriodNum) -> String {
    format!(".p{}.m3u8.tmp", period.value())
}

/// The file name of `file` for `container`.
#[must_use]
pub fn file_name(file: ArchiveFile, container: ArchiveContainer) -> String {
    match file {
        ArchiveFile::Media(period) => media_file_name(period, container),
        ArchiveFile::Playlist(period) => playlist_file_name(period),
    }
}

/// A period number exactly as the writer names it: decimal digits, no sign,
/// and no leading zero except `0` itself.
fn period_digits(digits: &str) -> Option<PeriodNum> {
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    digits.parse::<u32>().ok().map(PeriodNum::new)
}

/// Classify one directory entry's name, if it is an archive file for
/// `container`. Anything else (including another container's media files, a
/// `p+1.ts`, a zero-padded `p01.m3u8`, or the transient `.pN.m3u8.tmp`) is
/// `None`.
#[must_use]
pub fn classify(name: &str, container: ArchiveContainer) -> Option<ArchiveFile> {
    let rest = name.strip_prefix('p')?;
    if let Some(digits) = rest.strip_suffix(".m3u8") {
        return period_digits(digits).map(ArchiveFile::Playlist);
    }
    let digits = rest.strip_suffix(container.ext())?;
    period_digits(digits).map(ArchiveFile::Media)
}

/// The period a transient `.pN.m3u8.tmp` belongs to, if `name` is one. It
/// never holds a committed record, so it is not an [`ArchiveFile`].
#[must_use]
pub fn classify_playlist_tmp(name: &str) -> Option<PeriodNum> {
    let digits = name.strip_prefix(".p")?.strip_suffix(".m3u8.tmp")?;
    period_digits(digits)
}

/// One file an earlier run left on disk, with the size the filesystem
/// reported. [`crate::ArchiveWriter::seed`] needs the size so byte retention
/// covers periods it did not write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SeedFile {
    /// Which file this is.
    pub file: ArchiveFile,
    /// Its length in bytes.
    pub bytes: u64,
}

impl SeedFile {
    /// A seeded file and its size.
    #[must_use]
    pub fn new(file: ArchiveFile, bytes: u64) -> Self {
        Self { file, bytes }
    }
}

/// Separates a route name from its program number in the archive name of a
/// non-default program (`news@1538`). Never valid in a route name, so a
/// program archive can never be another route's default archive.
pub const PROGRAM_ARCHIVE_SEPARATOR: char = '@';

/// Decimal digits of the largest program number (`u16`).
pub const PROGRAM_NUMBER_MAX_DIGITS: usize = (u16::MAX.ilog10() + 1) as usize;

/// The longest route name a program archive name can be built for:
/// `<route>@<program_number>` must still be a valid [`ArchiveName`].
pub const MAX_ROUTE_NAME_LEN: usize =
    MAX_ARCHIVE_NAME_LEN - PROGRAM_ARCHIVE_SEPARATOR.len_utf8() - PROGRAM_NUMBER_MAX_DIGITS;

/// Which archive of a route a program records into: the default one, or the
/// named program's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ProgramArchive {
    /// The default program's, `<route>/`.
    Default,
    /// The archive of the program with this `program_number`,
    /// `<route>@<program_number>/`.
    Program(u16),
}

impl ProgramArchive {
    /// Which archive the program numbered `program_number` records into and
    /// is read from, chosen by service and never by the program's position in
    /// the stream: with `dvb_service_id` set, the default archive only for
    /// the program whose number it is; otherwise the default archive while
    /// the input carries one program (`multi_program` false) and the
    /// program's own once it has announced more than one.
    #[must_use]
    pub fn select(program_number: u16, dvb_service_id: Option<u16>, multi_program: bool) -> Self {
        let default = match dvb_service_id {
            Some(service) => service == program_number,
            None => !multi_program,
        };
        if default {
            Self::Default
        } else {
            Self::Program(program_number)
        }
    }

    /// The program number whose archive of route `route` `dir_name` names,
    /// for a directory listing entry of `root` (`None` for anything that is
    /// not a program archive of that route).
    ///
    /// `root`'s own default archive (`route` itself) is not a program, so it
    /// is `None`. The route prefix matches ignoring ASCII case, so a route
    /// renamed only in case still finds its archives on a case-insensitive
    /// filesystem; the caller opens the archive under the route's own
    /// spelling.
    #[must_use]
    pub fn from_dir_name(route: &str, dir_name: &str) -> Option<Self> {
        let prefix = dir_name.get(..route.len())?;
        if !prefix.eq_ignore_ascii_case(route) {
            return None;
        }
        let digits = dir_name
            .get(route.len()..)?
            .strip_prefix(PROGRAM_ARCHIVE_SEPARATOR)?;
        let program_number: u16 = digits.parse().ok()?;
        (program_number != 0 && program_number.to_string() == digits)
            .then_some(Self::Program(program_number))
    }

    /// This program archive's directory name under a route named `route`:
    /// the route's own name for [`ProgramArchive::Default`], else
    /// `<route>@<program_number>` (canonical decimal, no leading zero).
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when the result is not a safe directory component --
    /// an unsafe route name, or one too long for its `@<program_number>`
    /// suffix to stay within [`MAX_ARCHIVE_NAME_LEN`].
    pub fn dir_name(self, route: &str) -> Result<ArchiveName, ConfigError> {
        match self {
            Self::Default => ArchiveName::new(route),
            Self::Program(program_number) => ArchiveName::new(&format!(
                "{route}{PROGRAM_ARCHIVE_SEPARATOR}{program_number}"
            )),
        }
    }
}

/// The media file name an archived period's init is served under when a
/// catch-up playlist's `EXT-X-MAP` addresses it as one file:
/// `init-p{N}.mp4`. `None` for any other container, whose period has no
/// separate init.
#[must_use]
pub fn init_file_name(period: PeriodNum, container: ArchiveContainer) -> Option<String> {
    match container {
        ArchiveContainer::Fmp4 => Some(format!("init-p{}.mp4", period.value())),
        _ => None,
    }
}

/// The period an [`init_file_name`] names, if `name` is exactly one: the
/// inverse of the forward half, canonical decimal only. The init is not an
/// [`ArchiveFile`]: nothing stores it under this name.
#[must_use]
pub fn parse_init_file_name(name: &str) -> Option<PeriodNum> {
    let digits = name.strip_prefix("init-p")?.strip_suffix(".mp4")?;
    period_digits(digits)
}
