//! Blocking drivers over the sans-IO [`Reader`]: one for a source that can
//! seek, one for a source that can only move forward.
//!
//! [`Reader`] asks for structure byte ranges and yields descriptors; these
//! drivers answer each demand themselves and hand the caller only the material
//! steps. Neither holds a whole input: [`FileReader`] seeks to each demand and
//! [`ForwardReader`] discards what lies between demands through a fixed
//! buffer, so the reader's own [`Limits`] continue to bound every allocation.
//!
//! A progressive file whose `moov` follows its `mdat` is reached by
//! [`FileReader`] through header skips alone. [`ForwardReader`] cannot skip
//! media it has not read, so that file is the reader's typed
//! [`Error::MoovAfterMdatForwardOnly`].
//!
//! Both drivers report the movie's and each track's typed metadata as
//! [`DriverStep::Metadata`], and [`ForwardReader::read_sample`] reads the
//! samples of a fragmented file in file order, which is what makes a pipe or a
//! socket source work.
//!
//! See the streaming-first design §4.2 and ISO/IEC 14496-12:2026 §4.2, §8.2
//! (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`).

use std::io::{Read, Seek, SeekFrom};

use crate::error::Error;
use crate::limits::Limits;
use crate::reader::{Reader, ReaderConfig, SampleOrder, Source, Step, TrackInfo};
use crate::sample_table::SampleRef;
use broadcast_core::range::ByteRange;

/// Bytes discarded per read when a forward-only source must skip to the next
/// structure demand. One read allocation, reused for the whole run.
pub const DISCARD_CHUNK_BYTES: usize = 8192;

/// Bytes of the previous read a forward-only source retains, so a header it
/// must re-read with a `largesize` or `uuid` extension (ISO/IEC 14496-12:2026
/// §4.2) is answered without a backward seek. A box header occupies at most
/// 32 bytes (`size`, `type`, 64-bit `largesize`, 16-byte `usertype`).
pub const MAX_HEADER_REWIND_BYTES: usize = 32;

/// The largest structure range the reader can demand under `limits`: the
/// larger of a whole `moov`/index box and a whole fragment. A driver's
/// reusable buffer is bounded by it.
#[must_use]
pub fn max_need_bytes(limits: &Limits) -> u64 {
    limits.max_need_bytes()
}

/// Resolve a structure [`Need`](Step::Need) to the number of bytes a driver
/// should read: clamped to the known input length and refused above
/// [`max_need_bytes`] so the driver's buffer stays bounded by the caps.
pub fn need_read_len(
    range: ByteRange,
    total_len: Option<u64>,
    limits: &Limits,
) -> core::result::Result<usize, DriverError> {
    let available = match total_len {
        Some(total) => total.saturating_sub(range.offset()).min(range.len()),
        None => range.len(),
    };
    let cap = max_need_bytes(limits);
    if available > cap {
        return Err(DriverError::Format(Error::limit_exceeded(
            "structure need",
            cap,
            available,
        )));
    }
    usize::try_from(available).map_err(|_| {
        DriverError::Format(Error::InvalidInput(
            "structure need does not fit a buffer length",
        ))
    })
}

/// Convert a [`SampleRef`] size into a checked buffer length under the
/// reader's sample-size cap; a sample whose data is in another file is
/// [`DriverError::ExternalSample`], so no driver reads this file for it.
pub fn sample_read_len(
    sample: &SampleRef,
    limits: &Limits,
) -> core::result::Result<usize, DriverError> {
    if sample.location == crate::sample_table::SampleLocation::External {
        return Err(DriverError::ExternalSample {
            track: sample.track,
            offset: sample.offset,
        });
    }
    if sample.size > limits.max_sample_bytes {
        return Err(DriverError::Format(Error::limit_exceeded(
            "sample size",
            u64::from(limits.max_sample_bytes),
            u64::from(sample.size),
        )));
    }
    usize::try_from(sample.size).map_err(|_| {
        DriverError::Format(Error::InvalidInput(
            "sample size does not fit a buffer length",
        ))
    })
}

/// Append up to `len` bytes from `reader` to `out`, growing it as bytes
/// arrive: a source that ends early costs only what it delivered, never the
/// declared `len`. Returns the bytes read, fewer than `len` only at the end of
/// the source.
pub fn read_up_to<R: Read>(
    reader: &mut R,
    out: &mut Vec<u8>,
    len: usize,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    while total < len {
        let want = core::cmp::min(DISCARD_CHUNK_BYTES, len - total);
        let at = out.len();
        out.resize(at + want, 0);
        let read = match reader.read(&mut out[at..]) {
            Ok(read) => read,
            Err(error) => {
                out.truncate(at);
                return Err(error);
            }
        };
        out.truncate(at + read);
        if read == 0 {
            break;
        }
        total += read;
    }
    Ok(total)
}

fn read_exactly<R: Read>(
    reader: &mut R,
    out: &mut Vec<u8>,
    len: usize,
) -> core::result::Result<(), DriverError> {
    if read_up_to(reader, out, len)? < len {
        return Err(DriverError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "input ended inside the requested range",
        )));
    }
    Ok(())
}

/// Failure of a blocking driver.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DriverError {
    /// The underlying source failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The reader rejected the input.
    #[error(transparent)]
    Format(#[from] Error),
    /// A forward-only source cannot reach a sample whose data lies behind the
    /// bytes already consumed.
    #[error("sample at offset {offset} is behind the forward-only position {position}")]
    #[non_exhaustive]
    SampleBehindPosition {
        /// Absolute file offset of the sample's data.
        offset: u64,
        /// The byte offset the forward-only source has reached.
        position: u64,
    },
    /// The sample's data is in another file (a `url `/`urn ` data reference
    /// without the self-contained flag), which this driver does not open.
    #[error("sample at offset {offset} of track {track} is in another file")]
    #[non_exhaustive]
    ExternalSample {
        /// The sample's track.
        track: broadcast_core::ids::TrackId,
        /// Its offset in that other file.
        offset: u64,
    },
}

/// One owned classification of a reader [`Step`].
///
/// [`advance`] turns a borrow of the reader into this owned value, so a driver
/// can answer a [`Advance::Need`] and then return a track table it owns. A new
/// reader step kind is one arm here, shared by every driver.
#[derive(Debug)]
pub enum Advance {
    /// The reader needs this structure range.
    Need(ByteRange),
    /// The movie's track table.
    Tracks(Vec<TrackInfo>),
    /// A fragment's samples follow.
    Fragment(crate::reader::FragmentInfo),
    /// One sample descriptor.
    Sample(SampleRef),
    /// The movie's and tracks' metadata.
    Metadata(crate::metadata::MovieMetadata),
    /// Content the reader skipped, or a fault it tolerated.
    Damage(broadcast_core::damage::Damage),
    /// No more steps.
    Done,
}

/// Classify one reader [`Step`] into the owned [`Advance`] a driver acts on.
pub fn advance(step: Step<'_>) -> core::result::Result<Advance, DriverError> {
    match step {
        Step::Need(range) => Ok(Advance::Need(range)),
        Step::Tracks(tracks) => Ok(Advance::Tracks(tracks.to_vec())),
        Step::Fragment(info) => Ok(Advance::Fragment(info)),
        Step::Sample(sample) => Ok(Advance::Sample(sample)),
        Step::Metadata(metadata) => Ok(Advance::Metadata(metadata.clone())),
        Step::Damage(damage) => Ok(Advance::Damage(damage)),
        Step::Done => Ok(Advance::Done),
    }
}

/// A material reader step: [`Step`] without the [`Step::Need`] the drivers
/// answer themselves.
///
/// The track table is owned by the driver (cloned once, when the reader
/// surfaces it), so a returned step never keeps the reader borrowed.
#[derive(Debug)]
#[non_exhaustive]
pub enum DriverStep<'a> {
    /// Every track of the movie, in `moov` order. Emitted once.
    Tracks(&'a [TrackInfo]),
    /// A fragment's samples follow.
    Fragment(crate::reader::FragmentInfo),
    /// One sample descriptor, in the configured order.
    Sample(SampleRef),
    /// The movie's and each track's typed metadata. Emitted once, after
    /// [`DriverStep::Tracks`], only when the file carries `udta` or `meta`.
    Metadata(&'a crate::metadata::MovieMetadata),
    /// Content the reader skipped, or a fault it tolerated.
    Damage(broadcast_core::damage::Damage),
    /// No more steps.
    Done,
}

/// The reader, plus a seekable source that answers its demands.
#[derive(Debug)]
pub struct FileReader<R> {
    inner: R,
    reader: Reader,
    config: ReaderConfig,
    tracks: Vec<TrackInfo>,
    metadata: Option<crate::metadata::MovieMetadata>,
    buffer: Vec<u8>,
}

impl<R: Read + Seek> FileReader<R> {
    /// Wrap `inner`. When `config` names no total length, the source's own
    /// length fills it, so a box of size 0 can run to the end of the file.
    pub fn new(mut inner: R, config: ReaderConfig) -> std::io::Result<Self> {
        let config = match config.total_len() {
            Some(_) => config,
            None => {
                let total = inner.seek(SeekFrom::End(0))?;
                config.with_total_len(Some(total))
            }
        };
        Ok(Self {
            inner,
            reader: Reader::new(config.clone()),
            config,
            tracks: Vec::new(),
            metadata: None,
            buffer: Vec::new(),
        })
    }

    /// The next material step, answering every structure demand from the
    /// source.
    pub fn step(&mut self) -> core::result::Result<DriverStep<'_>, DriverError> {
        loop {
            match advance(self.reader.step()?)? {
                Advance::Need(range) => self.serve(range)?,
                Advance::Tracks(tracks) => {
                    self.tracks = tracks;
                    return Ok(DriverStep::Tracks(&self.tracks));
                }
                Advance::Fragment(info) => return Ok(DriverStep::Fragment(info)),
                Advance::Sample(sample) => return Ok(DriverStep::Sample(sample)),
                Advance::Metadata(metadata) => {
                    return Ok(DriverStep::Metadata(self.metadata.insert(metadata)));
                }
                Advance::Damage(damage) => return Ok(DriverStep::Damage(damage)),
                Advance::Done => return Ok(DriverStep::Done),
            }
        }
    }

    /// Read one sample's data into `out`, replacing its contents.
    pub fn read_sample(
        &mut self,
        sample: &SampleRef,
        out: &mut Vec<u8>,
    ) -> core::result::Result<(), DriverError> {
        let len = sample_read_len(sample, self.config.limits())?;
        out.clear();
        self.inner.seek(SeekFrom::Start(sample.offset))?;
        read_exactly(&mut self.inner, out, len)?;
        Ok(())
    }

    /// Seek to the last sync sample at or before `decode_time`, in `track`'s
    /// timescale.
    pub fn seek_to(
        &mut self,
        track: broadcast_core::ids::TrackId,
        decode_time: u64,
    ) -> core::result::Result<(), DriverError> {
        self.reader.seek_to(track, decode_time)?;
        Ok(())
    }

    /// The sans-IO [`crate::Reader`] this driver supplies bytes to.
    ///
    /// For the facts a [`DriverStep`] does not carry: the file's extended
    /// types, its identified media data, and the `mehd` duration.
    #[must_use]
    pub fn reader(&self) -> &crate::Reader {
        &self.reader
    }

    /// The progressive sample plan, once `moov` is parsed.
    #[must_use]
    pub fn plan(&self) -> Option<crate::plan::SamplePlan<'_>> {
        self.reader.plan()
    }

    /// The steps' sample order.
    #[must_use]
    pub fn order(&self) -> SampleOrder {
        self.config.order()
    }

    /// Recover the wrapped source.
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn serve(&mut self, range: ByteRange) -> core::result::Result<(), DriverError> {
        let len = need_read_len(range, self.config.total_len(), self.config.limits())?;
        self.buffer.clear();
        if len > 0 {
            self.inner.seek(SeekFrom::Start(range.offset()))?;
            read_exactly(&mut self.inner, &mut self.buffer, len)?;
        }
        self.reader.supply(range.offset(), &self.buffer)?;
        Ok(())
    }
}

/// The reader, plus a source that can only move forward.
///
/// A demand at the current position is read directly; a demand ahead of it is
/// reached by reading and discarding through one fixed [`DISCARD_CHUNK_BYTES`]
/// buffer. A demand behind it is the reader's typed
/// [`Error::MoovAfterMdatForwardOnly`].
///
/// Samples are handed out in file order whatever `config` asked for: the reader
/// then emits each sample's data at or after the bytes already consumed, which
/// is what makes [`ForwardReader::read_sample`] work over a pipe on a
/// fragmented input. A `SampleOrder::DecodeTime` order across the tracks of one
/// fragment is not file order, so this driver replaces it.
#[derive(Debug)]
pub struct ForwardReader<R> {
    inner: R,
    reader: Reader,
    config: ReaderConfig,
    tracks: Vec<TrackInfo>,
    metadata: Option<crate::metadata::MovieMetadata>,
    pos: u64,
    buffer: Vec<u8>,
    scratch: Vec<u8>,
    tail: Vec<u8>,
}

impl<R: Read> ForwardReader<R> {
    /// Wrap `inner`, forcing the reader to a forward-only source and to
    /// file-order samples.
    #[must_use]
    pub fn new(inner: R, config: ReaderConfig) -> Self {
        let config = config
            .with_source(Source::ForwardOnly)
            .with_order(SampleOrder::File);
        Self {
            inner,
            reader: Reader::new(config.clone()),
            config,
            tracks: Vec::new(),
            metadata: None,
            pos: 0,
            buffer: Vec::new(),
            scratch: vec![0u8; DISCARD_CHUNK_BYTES],
            tail: Vec::new(),
        }
    }

    /// The next material step, answering every structure demand from the
    /// source.
    pub fn step(&mut self) -> core::result::Result<DriverStep<'_>, DriverError> {
        loop {
            match advance(self.reader.step()?)? {
                Advance::Need(range) => self.serve(range)?,
                Advance::Tracks(tracks) => {
                    self.tracks = tracks;
                    return Ok(DriverStep::Tracks(&self.tracks));
                }
                Advance::Fragment(info) => return Ok(DriverStep::Fragment(info)),
                Advance::Sample(sample) => return Ok(DriverStep::Sample(sample)),
                Advance::Metadata(metadata) => {
                    return Ok(DriverStep::Metadata(self.metadata.insert(metadata)));
                }
                Advance::Damage(damage) => return Ok(DriverStep::Damage(damage)),
                Advance::Done => return Ok(DriverStep::Done),
            }
        }
    }

    /// Read one sample's data into `out`, replacing its contents. The sample
    /// must lie at or ahead of the bytes already consumed.
    pub fn read_sample(
        &mut self,
        sample: &SampleRef,
        out: &mut Vec<u8>,
    ) -> core::result::Result<(), DriverError> {
        if sample.offset < self.pos {
            return Err(DriverError::SampleBehindPosition {
                offset: sample.offset,
                position: self.pos,
            });
        }
        let len = sample_read_len(sample, self.config.limits())?;
        self.skip_to(sample.offset)?;
        out.clear();
        read_exactly(&mut self.inner, out, len)?;
        self.pos = sample.offset.saturating_add(u64::from(sample.size));
        self.tail.clear();
        Ok(())
    }

    /// Seek to the last sync sample at or before `decode_time`. A seek that
    /// would move the walk backwards is the reader's typed error.
    pub fn seek_to(
        &mut self,
        track: broadcast_core::ids::TrackId,
        decode_time: u64,
    ) -> core::result::Result<(), DriverError> {
        self.reader.seek_to(track, decode_time)?;
        Ok(())
    }

    /// The progressive sample plan, once `moov` is parsed.
    #[must_use]
    pub fn plan(&self) -> Option<crate::plan::SamplePlan<'_>> {
        self.reader.plan()
    }

    /// The steps' sample order.
    #[must_use]
    pub fn order(&self) -> SampleOrder {
        self.config.order()
    }

    /// Recover the wrapped source.
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn serve(&mut self, range: ByteRange) -> core::result::Result<(), DriverError> {
        let total = need_read_len(range, self.config.total_len(), self.config.limits())?;
        self.buffer.clear();
        let mut physical = range.offset();
        if range.offset() < self.pos {
            // A header the reader must re-read with its `largesize`/`uuid`
            // extension starts where the previous header did; borrow those
            // bytes from the retained tail instead of seeking backwards.
            let back = usize::try_from(self.pos - range.offset()).unwrap_or(usize::MAX);
            if back > self.tail.len() {
                return Err(DriverError::Format(Error::InvalidInput(
                    "a backward range needs a seekable source",
                )));
            }
            let start = self.tail.len() - back;
            let take = core::cmp::min(total, back);
            self.buffer
                .extend_from_slice(&self.tail[start..start + take]);
            physical = self.pos;
        } else {
            self.skip_to(range.offset())?;
        }
        let prefix = self.buffer.len();
        if prefix < total {
            read_up_to(&mut self.inner, &mut self.buffer, total - prefix)?;
        }
        let extra = self.buffer.len().saturating_sub(prefix);
        self.pos = physical.saturating_add(u64::try_from(extra).unwrap_or(u64::MAX));
        self.remember_tail();
        self.reader.supply(range.offset(), &self.buffer)?;
        Ok(())
    }

    fn remember_tail(&mut self) {
        let keep = core::cmp::min(self.buffer.len(), MAX_HEADER_REWIND_BYTES);
        self.tail.clear();
        if keep > 0 {
            let start = self.buffer.len() - keep;
            self.tail.extend_from_slice(&self.buffer[start..]);
        }
    }

    fn skip_to(&mut self, offset: u64) -> core::result::Result<(), DriverError> {
        let mut remaining = offset.saturating_sub(self.pos);
        while remaining > 0 {
            let chunk = core::cmp::min(
                usize::try_from(remaining).unwrap_or(usize::MAX),
                self.scratch.len(),
            );
            let read = self.inner.read(&mut self.scratch[..chunk])?;
            if read == 0 {
                return Err(DriverError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "input ended before the requested offset",
                )));
            }
            remaining = remaining.saturating_sub(u64::try_from(read).unwrap_or(u64::MAX));
            self.pos = self
                .pos
                .saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        }
        Ok(())
    }
}

/// A seekable source read through one window of the file, so a reader that
/// seeks to every range it needs does not cost a system call per range.
///
/// A read inside the window is a copy; a read at the window's end or outside
/// it seeks the source (only if it is not already there) and fills the window
/// from that position. A read as large as the window goes straight to the
/// source. The window records only bytes the source returned, never the end of
/// the file, so a source that grows is read to its new end.
#[derive(Debug)]
pub struct WindowReader<R> {
    inner: R,
    window: Vec<u8>,
    capacity: usize,
    start: u64,
    pos: u64,
    inner_pos: Option<u64>,
}

impl<R: Read + Seek> WindowReader<R> {
    /// Wrap `inner`, reading it `capacity` bytes at a time. The window is
    /// allocated at its first fill.
    #[must_use]
    pub fn new(inner: R, capacity: core::num::NonZeroUsize) -> Self {
        Self {
            inner,
            window: Vec::new(),
            capacity: capacity.get(),
            start: 0,
            pos: 0,
            inner_pos: None,
        }
    }

    /// The wrapped source.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn place_inner(&mut self) -> std::io::Result<()> {
        if self.inner_pos != Some(self.pos) {
            self.inner_pos = None;
            self.inner.seek(SeekFrom::Start(self.pos))?;
            self.inner_pos = Some(self.pos);
        }
        Ok(())
    }

    fn advance_inner(&mut self, read: usize) {
        self.inner_pos = self
            .inner_pos
            .map(|at| at.saturating_add(u64::try_from(read).unwrap_or(u64::MAX)));
    }

    fn window_end(&self) -> u64 {
        self.start
            .saturating_add(u64::try_from(self.window.len()).unwrap_or(u64::MAX))
    }
}

impl<R: Read + Seek> Read for WindowReader<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos < self.start || self.pos >= self.window_end() {
            self.place_inner()?;
            if out.len() >= self.capacity {
                self.inner_pos = None;
                let read = self.inner.read(out)?;
                self.inner_pos = Some(self.pos.saturating_add(u64::try_from(read).unwrap_or(0)));
                self.pos = self.pos.saturating_add(u64::try_from(read).unwrap_or(0));
                return Ok(read);
            }
            self.window.resize(self.capacity, 0);
            self.inner_pos = None;
            let read = match self.inner.read(&mut self.window) {
                Ok(read) => read,
                Err(error) => {
                    self.window.clear();
                    return Err(error);
                }
            };
            self.window.truncate(read);
            self.start = self.pos;
            self.inner_pos = Some(self.pos);
            self.advance_inner(read);
            if read == 0 {
                return Ok(0);
            }
        }
        let offset = usize::try_from(self.pos - self.start).unwrap_or(usize::MAX);
        let take = core::cmp::min(out.len(), self.window.len() - offset);
        out[..take].copy_from_slice(&self.window[offset..offset + take]);
        self.pos += u64::try_from(take).unwrap_or(0);
        Ok(take)
    }
}

impl<R: Read + Seek> Seek for WindowReader<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
            SeekFrom::End(delta) => {
                self.inner_pos = None;
                let end = self.inner.seek(SeekFrom::End(delta))?;
                self.inner_pos = Some(end);
                Some(end)
            }
        };
        let Some(target) = target else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek to a negative or overflowing position",
            ));
        };
        self.pos = target;
        Ok(target)
    }
}
