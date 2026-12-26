# broadcast-matroska 0.1.0

_Released 2026-12-04._

This is the first release of `broadcast-matroska`, the EBML (RFC 8794) and Matroska/WebM (RFC 9559) element layer below `transmux`: element syntax, scalar codecs, typed boxes, the sans-IO reader and the writer. It follows no published version and is non-breaking for a new caller, though the entries below record the caller-bound and error-shape decisions made before publication. Field order and encoded width are the file's, so parse → serialize is byte-identical on the committed fixtures.

## Highlights

- `reader::Reader` walks one Cluster header and one Block header at a time through `step`/`supply`, resolves unknown-size `Segment`/`Cluster` boundaries by sibling id, yields each laced frame as its own byte range, and surfaces `Info`/`Tracks`/`Cues` once. `seek_to` uses the last Cue at or before a time, or a recorded Cluster index when there are no Cues.
- `writer::Writer` emits the EBML header, unknown-size `Segment`, `SeekHead`, `Info`, `Tracks`, Clusters, `Cues` and the `Info.Duration` patch as `Write::Append`/`Write::At` values. `cut_cluster()` ends an open Cluster at a caller-known discontinuity.
- Every cap comes from the caller: `Limits::new(LimitValues { .. })` names all eleven numbers and `Limits::default()`, `new()` and `DEFAULT_MAX_*` are gone (#4385). `max_element_bytes` bounds only a whole element the caller holds (a Block body), not the `Segment`/`Cluster` the reader walks (#4708).
- `driver::{FileReader, ForwardReader}` answer the reader's demands over blocking sources, with bounded reads and a retained header tail so a forward-only source never seeks back.
- `matroska::statistics` types the mkvmerge `DURATION`, `NUMBER_OF_FRAMES`, `NUMBER_OF_BYTES`, `BPS`, `ENCODER`, `ENCODER_SETTINGS` and `_STATISTICS_*` tag names; a malformed value is a finding and the tag still reads.
- `TrackInfo` gained `codec_delay_ns` (Opus pre-skip), `seek_pre_roll_ns` (decoder fill after a seek), and `is_content_encrypted`; `writer::TrackSpec` gained `codec_delay_ns` and `seek_pre_roll_ns`. The writer does not emit the two timing fields yet.
- `Warning` converts into `broadcast_core::damage::Damage`, so a consumer above this crate speaks the workspace's one damage vocabulary. Permissive mode keeps playing after an oversized element, a corrupt `TrackEntry`, a bad Cues side read or an unknown child by reporting and skipping.
- `list_samples` and `remux` examples, differential goldens against the former `transmux` demux/mux path, a `matroska_reader` fuzz target and a 4 GiB soak cover the reader and writer.

## Breaking changes and migration

No published version exists; the host of a lower-level `Parse` caller meets these decisions when adopting the crate. They are recorded in `docs/history/MIGRATION-2026-12.md` sections 1, 7 and 13.

### Limits and parse entry points

`Limits::new(LimitValues { .. })` is the only way to build the caps. `Limits::default()`, `Limits::new()` and `DEFAULT_MAX_*` are gone, and `#[non_exhaustive]` was dropped so a caller builds `LimitValues` as a literal (#4385). `Document`, `EbmlHeader`, `EbmlHeaderChild`, `DocTypeExtension` and every master type implement `broadcast_core::ParseWith` (`Limits = Limits`) instead of an inherent `parse_with`; `Element` uses `ParsePrefix::parse_prefix` and `parse_document_start` takes `&Limits`. `Error::LimitExceeded` carries the shared `broadcast_core::error::LimitExceeded { what, limit, value }`.

### Types and error shape

`reader::ByteRange` is deleted: use `broadcast_core::range::ByteRange` with `offset()`, `len()` and checked `end()`. `Error::Truncated { what, need, have }` is deleted in favour of the shared `Error::BufferTooShort` kind with the same fields. `writer::TrackSpec` gained `codec_delay_ns` and `seek_pre_roll_ns` (both `None` where absent), `reader::BlockStep` gained `discard_padding: Option<i64>` and `Lacing::Ebml::delta_width` became `delta_widths: Vec<VintWidth>` (one width per delta, #4617). `writer::push_block` takes `bytes::Bytes` by value, not `&[u8]`. `Parse`, `Serialize` and the rest of the wire contract come from `broadcast_core`.

## Fixed

- **Element bound scope** (#4708): a known-size `Segment` over `max_element_bytes` no longer yields no tracks and no samples; an oversized Block is skipped with `Warning::MalformedBlock` (strict: `LimitExceeded`).
- **Permissive recovery**: oversized or unknown-size elements, a corrupt `TrackEntry`, a failed Cues side read and a bad `Cluster/Timestamp` are reported and skipped; `finish` no longer loses tracks after a truncated side read.
- **Integer widths and resync** (#4708, #4617, #4618, #4639): bodies wider than eight octets are skipped, signed deltas and mixed lace widths are read and written, `VintSize` never encodes the unknown marker for a known value, `ElementId::try_from_raw` refuses non-canonical ids, and `ElementIter` is fused after an error.
- **Seeking** (#4622): `seek_to` takes the Cues entry or Cluster with the greatest time not after the target, whatever the file order.
- **Memory** (#4342, #4343, #4363): a forward-only reader no longer indexes Clusters it cannot seek, `ForwardReader` keeps only the last rewind bytes, and `push_block` holds the handed-over `Bytes` rather than copying frames three times.

## Full changelog

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Added

- `reader::TrackInfo::is_content_encrypted`: whether the track's `ContentEncodings` hold a `ContentEncryption` (#4599).
- `matroska::statistics`: the typed view of the de-facto tag names a real file
  carries, `Tag::statistics()` and `Tags::statistics_for_track()` over
  `DURATION`, `NUMBER_OF_FRAMES`, `NUMBER_OF_BYTES`, `BPS`, `ENCODER`,
  `ENCODER_SETTINGS` and the `_STATISTICS_*` names mkvmerge writes: a duration
  in nanoseconds, a count, a bitrate, a text, and a `_STATISTICS_WRITING_DATE_UTC`
  as a `CivilDateTime`. A value that does not match its documented form is a
  `MalformedTag` finding and the tag still reads. `Targets::track_uids()`,
  `Targets::target_type_value()` and `Targets::target_type()` expose the
  target a tag applies to.
- `Warning` converts into `broadcast_core::damage::Damage` (`impl From`), so a
  consumer above this crate speaks the workspace's one damage vocabulary
  instead of translating the reader's own report enum.
- `writer::Writer::cut_cluster`: ends the open `Cluster` at a caller-known
  boundary (a container-level timeline discontinuity), flushing held Blocks
  first so the next one opens a new `Cluster`.
- `reader::TrackInfo::codec_delay_ns`: the track's `CodecDelay` (RFC 9559
  §5.1.4.1.6), which Opus uses to state its pre-skip. The writer does not emit
  it yet.
- `reader::TrackInfo::seek_pre_roll_ns`: the track's `SeekPreRoll`
  (RFC 9559 §5.1.4.1.26), the decoder fill a seek needs before output is
  correct. The writer does not emit it yet.
- Initial crate: EBML (RFC 8794) element framing, the scalar payload codecs,
  the EBML header, `Void` and `CRC-32`.
- The full Matroska (RFC 9559) element table with typed master and leaf
  elements, the `SimpleBlock`/`Block` header with none, Xiph, EBML and
  fixed-size lacing, and typed field accessors.
- Byte-identical round trips for every committed Matroska/WebM fixture,
  checked element by element; the element-id table is pinned to the private
  transcription at runtime.
- Hostile-input caps (`Limits`) for element depth, element size and child
  count, plus the reader's master, track, lace, Cues, Cluster-index,
  Block-header, read and resync caps.
- `reader::Reader`: the sans-IO reader (`step`/`supply`), one Cluster header
  and one Block header at a time, unknown-size `Segment`/`Cluster` boundaries
  found by RFC 8794 §6.2 sibling ids, every laced frame yielded with its own
  byte range, `Info`/`Tracks`/`Cues` surfaced once, and permissive-mode
  warnings with a bounded level-1 resync.
- `Reader::seek_to`: the last Cue point at or before a time (RFC 9559 §20), or
  a binary search over the recorded Cluster index when a file has no Cues.
- `writer::Writer`: EBML header, unknown-size `Segment`, `SeekHead`, `Info`,
  `Tracks`, Clusters cut by a caller span plus video keyframes and the
  `SimpleBlock` `i16` range, `Cues` and the `Info.Duration` patch, every write
  returned as `Write::Append`/`Write::At`.
- `writer::{info_element, tracks_element}` builders over the typed element
  model.
- `driver::{FileReader, ForwardReader}` blocking drivers under `std`, with
  bounded reads, frame reads by range, and a retained header tail so a
  forward-only source never seeks back.
- Differential goldens under `fixtures/mkv/golden/` recorded from `origin/main`
  `WebmDemux`/`MkvMuxStage`, and tests for the six fixtures through both
  drivers, at 1-byte/4 KiB/whole supplies, with unknown sizes, all three lacing
  forms, Cues seeking and a cue-less Cluster scan.
- `list_samples` and `remux` examples, a `matroska_reader` fuzz target and a
  4 GiB soak.

### Changed

- In `Mode::Permissive` a damaged file keeps playing: an oversized element
  size and an unknown-size element where the format does not allow it are
  reported and skipped instead of failing the file; a Block or Timestamp
  directly under the Segment (a Cluster whose size field was zero or short)
  continues the Cluster in force; a corrupt `TrackEntry` whose own header
  will not parse ends the `Tracks` parse but keeps the entries before it; a
  failed Cues side read (including one past the end of a truncated input)
  resumes the main walk; and a bad `Cluster/Timestamp` payload is reported and
  skipped. `finish` on a truncated side read no longer loses the tracks.
- In `Mode::Permissive` the reader types each `TrackEntry` on its own: a
  corrupt entry is reported and skipped while the other tracks are still
  announced (a strict reader still fails the whole `Tracks` master). An entry
  whose *own* children contain a corrupt run (a damaged numeric scalar such as
  a `CodecDelay` or `SeekPreRoll`) is re-typed child by child: the run is
  reported and dropped, and the track is announced with the fields around it.
- A malformed or out-of-range `Info.TimestampScale` is reported and the
  default scale is kept instead of failing the file in permissive mode.
- An element whose id is not a known Segment/Cluster child, or whose declared
  size runs past its parent, is reported and recovered by scanning for the
  next known element id; a resync that finds no boundary no longer emits a
  second report for the same damage.
- `Lacing::Ebml::delta_width: VintWidth` is `delta_widths: Vec<VintWidth>`, one width per delta (#4617).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `reader::ByteRange` is deleted: use `broadcast_core::range::ByteRange` (accessors, checked `end()`). An element whose range ends past the largest 64-bit offset is an `InvalidValue` error.
- `writer::TrackSpec` has two more fields, `codec_delay_ns` and `seek_pre_roll_ns` (`CodecDelay` and `SeekPreRoll`, RFC 9559 §5.1.4.1.6 and §5.1.4.1.7); a literal needs `None` for each. `tracks_element` writes them when set.
- Every cap is the caller's: `Limits::new(LimitValues { .. })` takes all eleven numbers, and `Limits::default()`, `Limits::new()` and every `DEFAULT_MAX_*` constant are gone (#4385).
- The typed `Parse` impls that injected default caps are replaced by `parse_with(bytes, &Limits)`: `Document`, `EbmlHeader`, `EbmlHeaderChild`, `DocTypeExtension` and every master type (`Segment`, `Tracks`, `Tags`, ...); `Element`'s is `Element::parse_at`, and `parse_document_start` takes the `Limits`.
- `Error::LimitExceeded` carries the shared `broadcast_core::error::LimitExceeded { what, limit, value }` (the caller's limit is now in the error) instead of `{ limit: &str, value }`.
- `driver::Advance::Cues` is a unit variant: the driver borrows the cue table from the reader (`Reader::cues`) instead of holding a second copy (#4343).
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `ElementHeader::parse` and `BlockHeader::parse` (the `(value, octets)`
  forms) are `broadcast_core::ParsePrefix::parse_prefix`.
- `ElementId::parse` and `VintSize::parse` (the `(value, octets)` forms) are
  `broadcast_core::ParsePrefix::parse_prefix`; `VintSize`'s `Parse` impl is
  unchanged.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::Truncated { what, need, have }` is removed: a short input is the shared
  `Error::BufferTooShort` kind (`broadcast_core::error::BufferTooShort`, same
  three fields).
- `reader::BlockStep` gains `discard_padding: Option<i64>` (nanoseconds): a
  `BlockGroup`'s `DiscardPadding` (RFC 9559 §5.1.3.5.7), positive for silence
  at the end of the Block and negative at its start. A caller that builds a
  `BlockStep` literal must set it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `Document`, `EbmlHeader`, `EbmlHeaderChild`, `DocTypeExtension` and every master type implement `broadcast_core::ParseWith` (`Limits = Limits`) instead of an inherent `parse_with`: call sites import the trait.
- `Limits` is no longer `#[non_exhaustive]` (its fields were already private; `LimitValues` is the literal a caller builds).

### Fixed

- `max_element_bytes` bounds only what a caller holds whole (a `SimpleBlock`/`Block` body); the `Segment`, `Cluster` and `BlockGroup` the reader walks, and elements it skips, are no longer judged by it. A known-size `Segment` above the cap (any mkvmerge or ffmpeg file over 256 MiB in the CLI and multimux) used to yield no tracks and no samples in permissive mode and `LimitExceeded` in strict mode (R9-1, #4708). A Block above the cap is skipped with `Warning::MalformedBlock` (strict: `LimitExceeded`).
- An integer body (Cluster `Timestamp`, `BlockDuration`, `DiscardPadding`) wider than eight octets is skipped without being requested (RFC 8794 §7.1, §7.2); an unknown-size `DiscardPadding`, an unparsable signed scalar, a `Timestamp` above `i64::MAX` and a Block whose timestamp overflows are findings in permissive mode and errors only in strict mode (R9-10, #4708).
- An unknown-size element inside a `BlockGroup` closes the group before the resync, so the Blocks after it are read.
- `ebml::ElementIter` no longer repeats an error: after one it is finished (`FusedIterator`), except an element over `max_element_bytes` that the slice holds whole, which is skipped and the walk continues; a header that does not parse, an unknown size and a size past the slice end the walk. A loop that skips errors terminates (#4639).
- `Reader::seek_to` without Cues takes the Cluster with the latest timestamp not after the target instead of stopping at the first later one: RFC 9559 does not require Clusters in timestamp order (#4622).
- `LaceHeader::frame_sizes` accepts a zero-length laced frame, as `Block::parse` always did (RFC 9559 does not forbid it): the reader delivers it as an empty frame range and the block round-trips byte for byte. The tests that pinned the refusal now assert the empty range (#4622).
- EBML lacing reads and writes every valid signed delta (RFC 9559 §10.3.3): the all-ones pattern is the largest positive delta of its width, and each delta keeps its own width, so a lace of mixed widths is no longer refused (#4617).
- `VintSize::minimal`, `resized` and `write` never produce the all-ones unknown-size marker for a known value: the value takes one more octet, and one with no known encoding is `SizeOverflow` (#4617).
- `ElementId::try_from_raw` accepts only a value whose written octets parse back to the same id (marker bit at the width's position); `0` and `0x8123` are refused (#4618).
- `Reader::seek_to` picks the Cues entry with the greatest time not after the target, whatever the file order of the points.
- A Block whose header or lace table is invalid is reported as `InvalidBlock` even when the block is larger than `max_block_header_bytes`; only a window too short to hold the header is the limit error.
- `Writer::push_block` takes the frame as `bytes::Bytes` and holds it as handed over instead of copying it, and a Cluster's output buffer is sized for its header too, so a frame is copied once (into its Cluster) rather than three times (#4363). Breaking: the `frame` parameter was `&[u8]`; `bytes` is a new dependency.
- A forward-only `Reader` no longer indexes Cluster headers for a cue-less seek it can never perform; `Limits::max_clusters` bounds the index of a seekable source only (`Reader::indexed_clusters` reports it) (#4342).
- `ForwardReader` keeps only the last rewind bytes of what it read, not a copy of every whole frame (#4343).

---

Published from tag `broadcast-matroska-v0.1.0`.
