# isobmff 0.2.4

_Released 2026-12-30._

For readers and rewriters of MP4, fragmented MP4 and HEIF: the reader bounds the heap a `moov`, `moof` or `meta` of tiny boxes can cost and no longer reports a false damage on long live streams; the writer keeps `co64` where the source had it; and the crate gains typed sample group entries, JPEG 2000 (`j2k`), camera motion metadata (`camm`), JPEG XL (`jxl`), and a `track_select` helper that takes one track out of a multiplexed fragmented movie.

## Behaviour changes

- **A structure of tiny boxes is bounded.** `Limits::max_structure_boxes` (4096 Embedded, 32 768 Device, 131 072 Server, 524 288 Headend; `with_max_structure_boxes`) is one budget for the boxes typed or kept in one top-level structure (#5178). A best-effort read reports the skipped children as one `LimitReached` damage (`boxes-over-limit`); the item reader reports `ImageFinding::BoxesOverBudget`; a strict read (`MovieBox::parse_with`, `Meta::parse_body`, `MovieFragmentBox::parse_body_limited`) returns `Error::LimitExceeded`. A rewrite of a best-effort read does not contain the skipped children. `MovieFragmentBox::parse_body_budgeted` stays uncapped.
- **`Reader::end_of_unit` forgets the `mdat` boxes of the ended unit** (#5254), so a long live stream no longer reaches `max_mdat_ranges_per_fragment` and gets a false `carry-budget-exceeded` report.
- **A progressive whole-file rewrite keeps a source `co64` as `co64`** in the source's `stbl` child order (#5138), so `camm-mapillary.mp4` rewrites byte for byte. A `stco` whose offsets no longer fit in 32 bits is still written as `co64`.
- **New sample group entries follow their syntax**: gaps stay `Unknown` without failing the box; `lbli` carries its reserved bit as read and `avss` refuses an inconsistent flag (#5307).

## What is new

- **Typed sample group description entries**: `rap ` (`VisualRandomAccessEntry`), `tele` (`TemporalLevelEntry`), `sap ` (`SAPEntry`), `edrp` (`VisualEdrapEntry`), `alst` (`AlternativeStartupEntry`), `it35` (`T35SampleGroupEntry`), `esgh` (`EssentialDescriptionsHierarchyEntry`), `rash` (`RateShareEntry`), `casg` (`CleanApertureEntry`), `drap` (`VisualDrapEntry`), `pasr` (`PixelAspectRatioEntry`), `stmi` (`SampleToMetadataItemEntry`), `avss` (`AvcSubSequenceEntry`), `avll` (`AvcLayerEntry`), `sync` (`SyncSampleEntry`), `tscl`, `tsas`, `stsa`, `lbli` (`LhvcExternalBaseLayerInfo`), `linf`, `nalm`, `scif`, `mvif`, `scnm`, `dtrt`, `vipr` (`ViewPriorityEntry`), AV1 entries `av1f`, `av1m`, `av1s`, `av1M`, and `3gag` (`PssAnnexGSampleGroupEntry`), `avcb` (`VideoHrdSampleGroupEntry`) (#5307). `prsl` is typed as `PreselectionGroup` (`ImageGroupBody::Preselection`).
- **`driver::read_up_to`** reads into its output instead of through a zeroed 8 KiB chunk (#5219); **`driver::WindowReader`** is a `Read + Seek` window over one file position.
- **`track_select`** (#5276): `init_for_track`, `segment_for_track` and `segment_track_sizes` take one track out of a multiplexed fragmented movie.
- **`j2k`** (ITU-T T.815): `J2kHeaderBox` (`ItemProperty::J2kH`, a sample-entry child), the `j2kL` layers box, `j2kP`, the `j2ki` visual sample entry (`SampleEntryVariant::J2ki`), `ItemType::J2k1` and the `j2ki` / `j2is` brands. Example `j2k_info`.
- **`camm`**: the camera motion metadata sample entry (`CameraMotionMetadataSampleEntry`, `SampleEntryVariant::Camm`, `TimedMetadataEntry::Camm`) and the little-endian sample packets `CammSample`, `CammPacket`, `GpsPacket`, `GpsFixType`. Example `camm_info`.
- **`jxl`**: the JPEG XL container boxes (`JxlFile`, `SignatureBox`, `LevelBox`, `CodestreamBox`, `PartBox`, `FrameIndexBox`, `ReconstructionBox`, `BrotliBox`, `ExifBox`), `JxlFile::assemble_codestream` with `CodestreamIssue`, `BoxForm`, `ContainerIssue`. Example `jxl_info`. The box layouts rest on libjxl and files `cjxl` wrote.
- **`Ac4SpecificBox::ac4_dsi`** now names `broadcast_bitstream::ac4_dsi::Ac4DsiV1` as its typed reader.

## Upgrading

No API break. A document with more boxes in one structure than the profile allows is now cut at the limit and reported; adjust `Limits::with_max_structure_boxes` when a legitimate file needs more.

---

Published from tag `isobmff-v0.2.4`.
