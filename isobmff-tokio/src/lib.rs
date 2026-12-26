//! The async (tokio) driver over the [`isobmff`] sans-IO MP4 reader: open an
//! ISO/IEC 14496-12:2026 file (progressive or fragmented MP4, CMAF, MOV)
//! through any `AsyncRead + AsyncSeek` source and walk its tracks, fragments
//! and samples without holding the file. [`AsyncFileReader`] answers the
//! reader's structure demands itself and yields the same
//! [`DriverStep`]s as the blocking [`isobmff::driver::FileReader`]; sample
//! bytes are fetched one at a time with [`AsyncFileReader::read_sample`].
//!
//! It sits directly on `isobmff` (box syntax, the reader state machine and
//! the blocking driver, whose buffer-sizing helpers and [`DriverError`] it
//! reuses so the two cannot drift) and `tokio`'s I/O traits. It holds one
//! `moov`/`moof` buffer bounded by the caller's [`isobmff::Limits`], never a
//! whole input; every cap is the application's, with no library default. The
//! reader is best effort: content it has to skip is reported as
//! [`DriverStep::Damage`] rather than ending the walk. When the
//! [`ReaderConfig`] names no total length, [`AsyncFileReader::new`] seeks to
//! the end to learn it, so a box of size 0 can run to the end of the file.
//! There is no forward-only form: the driver requires `AsyncSeek`.
//!
//! # Quickstart
//!
//! Walk a progressive MP4, count its samples per track, and read the first
//! sample's bytes:
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use isobmff::driver::DriverStep;
//! use isobmff::{Limits, ReaderConfig, SampleOrder};
//! use isobmff_tokio::AsyncFileReader;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let limits = Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_depth(16)
//!     .with_max_moov_bytes(256 << 20)
//!     .with_max_samples_per_track(50_000_000)
//!     .with_max_sample_bytes(64 << 20)
//!     .with_max_fragment_bytes(64 << 20)
//!     .with_max_metadata_item_bytes(16 << 20)
//!     .with_max_items(1 << 20)
//!     .with_max_properties(1 << 20)
//!     .with_max_references(1 << 20)
//!     .with_max_fragment_samples(1 << 26)
//!     .with_max_item_ranges(1 << 20)
//!     .with_max_zero_width_trun_samples(1 << 20)
//!     .with_max_remembered_indexes(16)
//!     .with_max_carried_box_bytes(0)
//!     .with_max_resync_scan_bytes(64 << 20)
//!     .with_max_mdat_ranges_per_fragment(1 << 16)
//!     .with_max_top_level_boxes(1 << 20);
//! let file = tokio::fs::File::open("../fixtures/mp4/progressive/av-prog.mp4").await?;
//! let config = ReaderConfig::new(limits).with_order(SampleOrder::File);
//! let mut reader = AsyncFileReader::new(file, config).await?;
//!
//! let mut counts = BTreeMap::new();
//! let mut first = None;
//! loop {
//!     match reader.step().await? {
//!         DriverStep::Tracks(tracks) => println!("{} tracks", tracks.len()),
//!         DriverStep::Sample(sample) => {
//!             *counts.entry(sample.track).or_insert(0u32) += 1;
//!             first.get_or_insert(sample);
//!         }
//!         DriverStep::Damage(damage) => eprintln!("skipped: {damage}"),
//!         DriverStep::Done => break,
//!         _ => {}
//!     }
//! }
//! assert_eq!(counts.len(), 2);
//!
//! let mut bytes = Vec::new();
//! reader.read_sample(&first.expect("a sample"), &mut bytes).await?;
//! assert!(!bytes.is_empty());
//! # Ok(())
//! # }
//! ```
//!
//! # How do I...
//!
//! - Open an MP4 and list its tracks and sample counts:
//!   [`AsyncFileReader::new`], [`AsyncFileReader::step`], [`DriverStep`],
//!   `examples/list_samples.rs`.
//! - Read one sample's bytes: [`AsyncFileReader::read_sample`],
//!   `examples/read_sample.rs`.
//! - Choose file order or decode order: [`ReaderConfig::with_order`],
//!   [`SampleOrder`], `examples/list_samples.rs`.
//! - Seek to a decode time: [`AsyncFileReader::seek_to`]; no example yet.
//! - Get the progressive sample plan once `moov` is parsed:
//!   [`AsyncFileReader::plan`]; no example yet.
//! - Hear about skipped or damaged content: [`DriverStep::Damage`]; the
//!   Quickstart above.
//!
//! # Modules
//!
//! The crate has no public modules: [`AsyncFileReader`] and the async
//! [`read_up_to`] helper are at the root, and the step, error and
//! configuration types come from [`isobmff`].
//!
//! # Feature flags
//!
//! None. The blocking `isobmff::driver` this crate builds on is behind
//! `isobmff`'s `std` feature, which this crate always enables.
//!
//! # Spec citations
//!
//! ISO/IEC 14496-12:2026 (ISO Base Media File Format), as implemented by
//! [`isobmff`]; this crate adds only the async I/O.

#![forbid(unsafe_code)]
#![cfg_attr(doctest, doc = include_str!("../README.md"))]
#![deny(missing_docs)]

use std::io::SeekFrom;

use isobmff::driver::{Advance, DriverError, DriverStep, advance, need_read_len, sample_read_len};
use isobmff::{Reader, ReaderConfig, SampleOrder, SampleRef, TrackInfo};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};

/// Append up to `len` bytes from `reader` to `out`, growing it as bytes
/// arrive: a source that ends early costs only what it delivered, never the
/// declared `len`. Returns the bytes read, fewer than `len` only at the end of
/// the source. The async counterpart of [`isobmff::driver::read_up_to`].
pub async fn read_up_to<R: AsyncRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    len: usize,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    while total < len {
        let want = core::cmp::min(isobmff::driver::DISCARD_CHUNK_BYTES, len - total);
        let at = out.len();
        out.resize(at + want, 0);
        let read = match reader.read(&mut out[at..]).await {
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

async fn read_exactly<R: AsyncRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    len: usize,
) -> std::io::Result<()> {
    if read_up_to(reader, out, len).await? < len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "input ended inside the requested range",
        ));
    }
    Ok(())
}

/// An [`isobmff::Reader`] plus an async seekable source that answers its
/// demands.
#[derive(Debug)]
pub struct AsyncFileReader<R> {
    inner: R,
    reader: Reader,
    config: ReaderConfig,
    tracks: Vec<TrackInfo>,
    metadata: Option<isobmff::metadata::MovieMetadata>,
    buffer: Vec<u8>,
}

impl<R: AsyncRead + AsyncSeek + Unpin> AsyncFileReader<R> {
    /// Wrap `inner`. When `config` names no total length, the source's own
    /// length fills it.
    pub async fn new(mut inner: R, config: ReaderConfig) -> std::io::Result<Self> {
        let config = match config.total_len() {
            Some(_) => config,
            None => {
                let total = inner.seek(SeekFrom::End(0)).await?;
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
    pub async fn step(&mut self) -> Result<DriverStep<'_>, DriverError> {
        loop {
            match advance(self.reader.step()?)? {
                Advance::Need(range) => self.serve(range).await?,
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
    pub async fn read_sample(
        &mut self,
        sample: &SampleRef,
        out: &mut Vec<u8>,
    ) -> Result<(), DriverError> {
        let len = sample_read_len(sample, self.config.limits())?;
        out.clear();
        self.inner.seek(SeekFrom::Start(sample.offset)).await?;
        read_exactly(&mut self.inner, out, len).await?;
        Ok(())
    }

    /// Seek to the last sync sample at or before `decode_time`, in `track`'s
    /// timescale.
    pub async fn seek_to(
        &mut self,
        track: broadcast_core::ids::TrackId,
        decode_time: u64,
    ) -> Result<(), DriverError> {
        self.reader.seek_to(track, decode_time)?;
        Ok(())
    }

    /// The progressive sample plan, once `moov` is parsed.
    #[must_use]
    pub fn plan(&self) -> Option<isobmff::plan::SamplePlan<'_>> {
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

    async fn serve(&mut self, range: broadcast_core::range::ByteRange) -> Result<(), DriverError> {
        let len = need_read_len(range, self.config.total_len(), self.config.limits())?;
        self.buffer.clear();
        if len > 0 {
            self.inner.seek(SeekFrom::Start(range.offset())).await?;
            read_exactly(&mut self.inner, &mut self.buffer, len).await?;
        }
        self.reader.supply(range.offset(), &self.buffer)?;
        Ok(())
    }
}
