# isobmff 0.2.1

_Released 2026-12-17._

## Security

Three hostile-input amplifications in the reader are closed:

- `ItemReader` deep-copied an associated property for every association, so a still image with one large opaque property and thousands of repeated associations amplified its heap by the association count. Properties are now shared and each item/property pair is kept once (#4930).
- A `moof` with many track fragments for an undeclared track spent quadratic time moving the warning queue; warnings now drain in constant time and the finding is reported once per track per fragment (#4931).
- A file of many small `sidx` boxes cost quadratic CPU and an unbounded seen-set; the reader now remembers at most the caller's `max_remembered_indexes` offsets with map lookup (#4932).

## Highlights

- **Writer data-loss fixes.** An append-only `ProgressiveWriter` no longer drops samples whose bytes an alias already wrote or that are empty, and `finish` refuses to close with samples still in the reorder buffer (#5001). A rewrite whose source names one offset for two chunks of different lengths now writes the longer sample whole (#5002, found by the `isobmff_whole_file` fuzz target).
- **CMAF Addressable Resource Index** (`cmaf_ari`, ISO/IEC 23009-1:2026 Annex M.2), built from the specification; no ARI file exists publicly.
- **Apple Stereo Video 1.0** boxes (`cams`, `blin`, `cmfy`, `dadj`, `proj`/`prji`/`rect`, `hfov`), citing the final 1.0 text instead of the beta.
- Spec-only typed boxes for twelve codes from held final specifications, 21 more MP4RA identifier codes, and `BoxHeaderForm` so every box keeps its encoded `size` form. The MP4RA tables now count no held-but-untyped code.
- `fragmented_segment` copies an unprotected fragment's media once instead of four times.

## Upgrading

`FragmentInfo::layout` is an `Arc<FragmentLayout>` (technically breaking; dereference it as before). This ships as a patch under the workspace's 0.x policy.

## Changes in detail

### Changed

- Technically breaking: `FragmentInfo::layout` is now an `Arc<FragmentLayout>` rather than an owned `FragmentLayout`; the reader's pending fragment layout is shared too, and a resolved fragment's info is moved to the caller instead of copied, so reading a fragmented file no longer deep-copies each fragment's recorded wire layout twice. No layout bytes or field values change (#4946).
- `fragmented_segment` writes `moof`, the `mdat` header and the samples straight into one output buffer, choosing the 64-bit `mdat` header when the payload needs it, so an unprotected fragment's media is copied once instead of four times. `moof_offset` and the derived `trun` offsets use the real header width on both the moof-first and media-first paths. Bytes for unprotected fragments are unchanged (#4947).
- `ItemWriter::add_item_from_range` takes its already-bounded in-memory file image as `file_bytes`; the error text now names the image instead of a source (#4560).
- MP4RA coverage: 52 untyped codes move from held to not held, because no held document defines them. The 14 Apple `udta` atoms (`ades`, `angl`, `clfn`, `clid`, `cmid`, `cmnm`, `date`, `manu`, `modl`, `reel`, `scen`, `shot`, `slno`, `swre`) and the `ilce`/`seam` sample groups appear in neither the QuickTime book nor the Apple Stereo Video text; the V3C (23090-10) and UNCV (23001-17) codes rest only on drafts (finals held as previews). Twelve codes whose syntax is now held (`ID32`, `ccid`, `cvru`, `lrcu`, `suep`, `cstb`, `evti`, `wmpi`, `g719`, `av3a`, `avst`, `cuvv`) are typed as spec-only (see Added). The MP4RA tables now count 0 held-untyped and 394 not-held codes (`isobmff/docs/COVERAGE.md`).
- The Apple stereo video boxes (`vexu`, `must`, `eyes`, `stri`, `hero`) now cite the final 1.0 specification instead of the 1.9.8 beta; their layouts are unchanged. The 1.0 specification drops the beta's view packing and lens collection boxes, which stay verbatim children.

### Added

- `BoxHeaderForm` names a box's encoded `size` form (compact, largesize or to-end), and `BoxHeader::form` reads it. Every Adobe F4V/DRM box and ISMACryp box (`KmsBox`, `SampleFormatBox`, `SaltBox`) exposes it through `header_form()` (#4929).
- `cmaf_ari`: the CMAF Addressable Resource Index of ISO/IEC 23009-1:2026 Annex M.2, read and written: the `cari` metadata sample entry, its `carc` configuration box and the per-chunk `CmafAriSample` (`AriTrackChunk`, `AriPredictionPair`), parsed with `CmafAriSample::parse_sample` against the configuration that lays it out; a `carc` of a version or flags other than 0 is refused. The printed syntax gives `carc` to both the sample entry and its FullBox; the entry follows M.2.1 and the clause 4 identifier table (`cari`). Spec-built: no ARI file exists anywhere public. Fuzz target `isobmff_cmaf_ari`, which found that an unterminated `quality_identifier` was accepted; it is now refused (#4605).
- Spec-only typed boxes and sample entries from held final specifications: `ID32` (and its handler), the OMA DRM `ccid`/`cvru`/`lrcu`, the ISO SRTP `ccid`, ONVIF `suep`/`cstb`, ATSC `evti` and its delivery wrapper, ETSI `wmpi`, ITU-T G.719's `g719` and `d719`, Audio Vivid's `av3a`, AVS2's `avst`, and HDR Vivid's `cuvv`. Each parses and serializes from its syntax table and is marked spec-only because no real file containing it was available; the generated `SPEC_ONLY` list and MP4RA counts cover them.
- Apple Stereo Video ISOBMFF Extensions 1.0 (2025-06-09) boxes in `quicktime`: `StereoCameraSystemBox` (`cams`) with `StereoCameraSystemBaselineBox` (`blin`, micrometres), `StereoComfortBox` (`cmfy`) with `StereoComfortDisparityAdjustmentBox` (`dadj`, signed, `DISPARITY_ADJUSTMENT_LIMIT`), `ProjectionBox` (`proj` inside `vexu`) with `ProjectionInformationBox` (`prji`, `ProjectionKind`) and `RectilinearProjectionBox` (`rect`), and `HorizontalFieldOfViewBox` (`hfov`, reached through `SampleEntryVariant::horizontal_field_of_view`). `StereoViewBox` gains `camera_system`, `comfort` and `baseline`, `VideoExtendedUsageBox` gains `projection`; the new children are `StereoViewChild`/`VideoExtendedUsageChild` variants and a child that does not parse stays verbatim.
- MP4RA coverage rows (typed, not registered) for the Apple `must`, `eyes`, `hero`, `cams`, `blin`, `cmfy`, `dadj`, `prji`, `rect` and `hfov`, each proved by a byte-exact round trip.
- 21 MP4RA identifier codes whose defining documents are held: 19 brands (`3gvr`, `3vra`, `3vrb`, `3vrm`, `3gmA`, `3gtv`, `opf2`, `slh1`, `slh2`, `slh3`, `dts1`, `dts2`, `dts3`, `cafr`, `aid3`, `cdm1`, `cdm4`, `ca3a`, `iamf`) in `Brand` and two track-reference types (`cdtg`, `shsc`) in `TrackReferenceType`. Each doc cites the clause in the private transcription. The `iamf` and `opf2` brands are read from real files and round-trip byte for byte.

### Fixed

- An append-only `ProgressiveWriter` no longer drops samples when a sample's bytes were already written by an alias or the sample is empty: the writer now marks it done at its own file-order position and advances only through the reorder drain, instead of moving the cursor one step from wherever it happened to be. `finish` returns `Error::ReorderBufferNotEmpty` instead of silently closing a file whose reorder buffer still holds samples (#5001).
- A progressive rewrite whose source names one offset for two chunks holding samples of different lengths now writes the longer sample whole. The writer deduplicated aliased samples by start offset alone, so when the shorter one came first the longer one was skipped and its tail left as zeros; it now writes only the bytes past what an earlier alias already covered. Found by the `isobmff_whole_file` fuzz target (crash-9b4990ff).
- `abst` preserves a nested `asrt`/`afrt` box's size-0 "extends to the end" header form on serialize, as well as `size = 1` largesize headers on the outer box and its children, so parse/serialize stays byte-identical for every form (#4929).
- The reader remembers at most the caller's `max_remembered_indexes` distinct `sidx` offsets and presentation times, with map lookup instead of a linear scan, so a file of many small index boxes no longer costs quadratic CPU or an unbounded seen-set. An sidx offset below the remembered high-water mark is treated as unknown rather than new, so seeking back does not spend the carried-index budget or report false damage; presentation times still dedup by exact match, so muxed tracks keep indexes in their own timescales (#4932).
- The reader drains warnings from a queue in constant time, and a `moof` with many track fragments for a track the `moov` does not declare now reports one `undeclared-track` finding per track per fragment instead of one per `traf`, so a hostile fragment no longer spends quadratic time moving the warning queue (#4931).
- `ItemReader` shares an associated property between all the items that name it instead of deep-copying it per association, keeps one association per item/property index (merging a later essential bit), and treats index 0 as "no property" as before (#4930). A hostile still image with one large opaque property and thousands of repeated associations no longer amplifies its heap by the association count.
- `Vp9ConfigurationBox::rfc6381` and `rfc6381_for` write the optional codecs-string fields (`.CC.cp.tc.mc.FF`) when one of them states something other than its default, so a 4:4:4 or full-range stream is no longer named by the short form that stands for 4:2:0 legal range (VP Codec ISO Media File Format Binding, "Codecs Parameter String"; #4880).

---

Published from tag `isobmff-v0.2.1`.
