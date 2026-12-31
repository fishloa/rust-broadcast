# isobmff 0.2.4

_Released 2026-12-30._

For readers and rewriters of MP4, fragmented MP4 and HEIF: `timecode_from_sample` now gives the right start timecode for `tmcd` tracks written by ffmpeg and Apple's AVAssetWriter (they were read wrongly before), and drop-frame timecodes are supported; the reader bounds the heap a `moov`, `moof` or `meta` of tiny boxes can cost and no longer reports a false damage on long live streams; the writer keeps `co64` where the source had it; and the crate gains typed sample group entries, JPEG 2000 (`j2k`), camera motion metadata (`camm`), JPEG XL (`jxl`), and a `track_select` helper that takes one track out of a multiplexed fragmented movie.

## Behaviour changes

- **A structure of tiny boxes is bounded.** `Limits::max_structure_boxes` (4096 Embedded, 32 768 Device, 131 072 Server, 524 288 Headend; `with_max_structure_boxes`) is one budget for the boxes typed or kept in one top-level structure (#5178). A best-effort read reports the skipped children as one `LimitReached` damage (`boxes-over-limit`); the item reader reports `ImageFinding::BoxesOverBudget`; a strict read (`MovieBox::parse_with`, `Meta::parse_body`, `MovieFragmentBox::parse_body_limited`) returns `Error::LimitExceeded`. A rewrite of a best-effort read does not contain the skipped children. `MovieFragmentBox::parse_body_budgeted` stays uncapped.
- **`Reader::end_of_unit` forgets the `mdat` boxes of the ended unit** (#5254), so a long live stream no longer reaches `max_mdat_ranges_per_fragment` and gets a false `carry-budget-exceeded` report.
- **A progressive whole-file rewrite keeps a source `co64` as `co64`** in the source's `stbl` child order (#5138), so `camm-mapillary.mp4` rewrites byte for byte. A `stco` whose offsets no longer fit in 32 bits is still written as `co64`.
- **New sample group entries follow their syntax**: gaps stay `Unknown` without failing the box; `lbli` carries its reserved bit as read and `avss` refuses an inconsistent flag (#5307).

- **`timecode_from_sample` gives the right start timecode for the `tmcd` tracks that ffmpeg and Apple's AVAssetWriter write** (#5356). Both store the start as a frame number with the `Counter` flag clear. The old code read that number as packed hours, minutes, seconds and frames whenever its bytes could pass for a time, so ffmpeg's `-timecode 10:00:00:00` at 24 fps came out as `00:13:47:00`. The sample is now always a frame number (signed when the flag is clear, which gives `negative`). Anyone who reads the start timecode of a file from ffmpeg or an Apple writer, such as a player, a transcoder or a checker built on this crate, got a wrong value for many files and gets the right one now.
- **The frame rate of a timecode track is the entry's `number_of_frames`** (30 for 30000/1001, 24 for 24000/1001) and no longer `timescale / frame_duration` rounded down, so `01:00:00:00` at 29.97 no longer reads `01:02:04:04`. `TimecodeEntry::frames_per_second` returns that value; when `number_of_frames` is zero in a damaged file it returns the ratio rounded up.
- **A flag-clear sample in the packed form that Apple's documentation describes is no longer recognised**: it cannot be told from a frame number, and neither writer produces it.
- **`packed_language_code` is now a `const fn` and gives what `packed_language` gives**: a character outside `a..=z` fills only its own 5-bit subfield instead of spilling into the neighbouring subfields and the pad bit (ISO/IEC 14496-12:2026 8.4.2.3, 8.10.2). Letters pack as before (#5349).

## What is new

- **Typed sample group description entries**: `rap ` (`VisualRandomAccessEntry`), `tele` (`TemporalLevelEntry`), `sap ` (`SAPEntry`), `edrp` (`VisualEdrapEntry`), `alst` (`AlternativeStartupEntry`), `it35` (`T35SampleGroupEntry`), `esgh` (`EssentialDescriptionsHierarchyEntry`), `rash` (`RateShareEntry`), `casg` (`CleanApertureEntry`), `drap` (`VisualDrapEntry`), `pasr` (`PixelAspectRatioEntry`), `stmi` (`SampleToMetadataItemEntry`), `avss` (`AvcSubSequenceEntry`), `avll` (`AvcLayerEntry`), `sync` (`SyncSampleEntry`), `tscl`, `tsas`, `stsa`, `lbli` (`LhvcExternalBaseLayerInfo`), `linf`, `nalm`, `scif`, `mvif`, `scnm`, `dtrt`, `vipr` (`ViewPriorityEntry`), AV1 entries `av1f`, `av1m`, `av1s`, `av1M`, and `3gag` (`PssAnnexGSampleGroupEntry`), `avcb` (`VideoHrdSampleGroupEntry`) (#5307). `prsl` is typed as `PreselectionGroup` (`ImageGroupBody::Preselection`).
- **Drop-frame timecodes** (#5356): with the entry's drop-frame flag set and a rate of 30 or 60 frames, `timecode_from_sample` gives the drop-frame label (`01:00:00;00` is frame 107 892 at 29.97), checked against ffmpeg's `-timecode 01:00:00;00` files around every minute and tenth minute. `sample_from_timecode` is the way back: the four sample bytes for a `Timecode`, refusing a label that the drop-frame count skips.
- **`driver::read_up_to`** reads into its output instead of through a zeroed 8 KiB chunk (#5219); **`driver::WindowReader`** is a `Read + Seek` window over one file position.
- **`track_select`** (#5276): `init_for_track`, `segment_for_track` and `segment_track_sizes` take one track out of a multiplexed fragmented movie.
- **`j2k`** (ITU-T T.815): `J2kHeaderBox` (`ItemProperty::J2kH`, a sample-entry child), the `j2kL` layers box, `j2kP`, the `j2ki` visual sample entry (`SampleEntryVariant::J2ki`), `ItemType::J2k1` and the `j2ki` / `j2is` brands. Example `j2k_info`.
- **`camm`**: the camera motion metadata sample entry (`CameraMotionMetadataSampleEntry`, `SampleEntryVariant::Camm`, `TimedMetadataEntry::Camm`) and the little-endian sample packets `CammSample`, `CammPacket`, `GpsPacket`, `GpsFixType`. Example `camm_info`.
- **`jxl`**: the JPEG XL container boxes (`JxlFile`, `SignatureBox`, `LevelBox`, `CodestreamBox`, `PartBox`, `FrameIndexBox`, `ReconstructionBox`, `BrotliBox`, `ExifBox`), `JxlFile::assemble_codestream` with `CodestreamIssue`, `BoxForm`, `ContainerIssue`. Example `jxl_info`. The box layouts rest on libjxl and files `cjxl` wrote.
- **`Ac4SpecificBox::ac4_dsi`** now names `broadcast_bitstream::ac4_dsi::Ac4DsiV1` as its typed reader.

## Other changes

- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; `name()` and the code conversions of these enums are now `const fn`.

## Empty tracks in a segment

A track that has no sample for a stated time can now be written into a fragment as a track fragment that says so: `tfhd` with `duration-is-empty` and `default_sample_duration`, and `tfdt`, with no `trun` (ISO/IEC 14496-12:2026 8.8.7, 8.8.8). The DASH origin uses it to answer a request for a track that is empty for a while (#5385).

- **`writer::fragmented_segment_parts`** takes `TrackFragment`s in track order, each the samples of a track (`TrackFragment::Samples`) or `EmptyTrack` (`TrackFragment::Empty`). A fragment of empty tracks only is a `moof` and an `mdat` of 8 bytes. `fragmented_segment` calls it and writes the same bytes as before; a recorded layout refuses an empty track.
- **`Reader`** advances a track's decode time over a `duration-is-empty` track fragment by its `default_sample_duration` (the `trex` default when the `tfhd` states none). The next fragment with no `tfdt` took the time from before the empty one.
- **`track_select::segment_for_track`** writes such an empty track when the tracks are taken out of a segment that has no sample of the track asked for.

`track_select::segment_track_spans` and `TrackSpan` state where each track of a media segment starts (`tfdt`), is first shown, how long it lasts and how many bytes it takes on its own, read without the init segment; `segment_track_sizes` is its view of the sizes.

What to do: nothing. `fragmented_segment` writes the same bytes as before; a recorded layout keeps refusing an empty track.

## Upgrading

No API break, but the value `timecode_from_sample` returns for a `tmcd` track changes where the old one was wrong: check code that stored or compared start timecodes read with 0.2.3 or earlier. A document with more boxes in one structure than the profile allows is now cut at the limit and reported; adjust `Limits::with_max_structure_boxes` when a legitimate file needs more.

---

Published from tag `isobmff-v0.2.4`.
