# Changelog

All notable changes to `isobmff` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Whole-file rewrites of progressive files with several `mdat` boxes or several tracks pointing at one sample range are byte-identical: the plan carries the source box positions and header forms, the writer emits each box at its source boundary and writes a shared byte range once while every track's chunk offsets name it (#4704).
- The progressive writer emits no write for a zero-length sample, so a duplicate zero-size track does not claim a range its samples share (#4704).
- The fragmented writer skips a recorded track whose `trun` declares samples the walk never delivered instead of failing the whole rewrite with `LayoutMismatch` (#4704).
- A whole-file rewrite carries a source `styp` and the boxes around its segment index, one `sidx` per segment, and a recorded `sidx`'s reference count, duration, size, SAP fields and first offset when those agree with the fragments written, so those files rewrite byte for byte (#4704).
- A `trun.data_offset` that leaves the signed 32-bit field is now a typed `Error::FragmentTooLarge` instead of `InvalidValue`, so a rewrite whose source fragment cannot be placed in the output refuses with the size-limit class the callers already handle (#4704).
- The fragmented writer carries the bytes past a recorded `trun` sample table instead of dropping them, so a fragment whose run has a tail rewrites byte for byte (#4704).
- Checked arithmetic on file-supplied times and offsets: a `trun` duration that runs a decode time past `u64`, a `sidx` reference end past `u64` or a `dref` bias that runs a sample offset past `u64` is reported as `DamageKind::MediaUnitDropped` and dropped (typed `Error::ArithmeticOverflow` in `Mode::Strict`), never pinned to a maximum or zero. The fragmented writer refuses a negative sync time, a decode time past `u64` or a fragment whose end leaves the file offset range instead of emitting a wrong timestamp (#4704).

### Breaking

- `writer::Layout` is no longer `Copy` (it carries the source `mdat` spans) and gains `mdats: Vec<plan::MdatSpan>` with `Layout::with_mdats`. `plan::MovieShell` gains `mdats: Vec<plan::MdatSpan>`. `plan::SamplePlan::new` takes one more argument. `plan::SourceChunks::new` is the constructor for the new-plan field (#4704).
- `plan::MdatSpan` is new (`new`, `payload_len`, `end`), as is `writer::ProgressiveWriter` behaviour: `media_lead`/`leading_mdats` accept a caller's bytes but emit nothing when the source `mdat` layout is reproduced (#4704).
- `frag_layout::SegmentIndexForm` is no longer `Copy` and gains `reserved`, `first_offset`, `references: Vec<SegmentIndexReference>` and `fragments`; `SegmentIndexReference`, `FragmentIndex::index_prefix`/`index_suffix`/`per_fragment_index` are new. The fragmented writer emits the recorded per-segment index boxes before their own fragment (#4704).
- `frag_layout::RunLayout` gains `trailing: Vec<u8>` (the bytes past the recorded `trun` sample table).
- `Error::ArithmeticOverflow` and `Error::TimeOverflow` are new variants.

### Added

- `tests/it/outside_construct.rs`: an outside-crate round-trip of every writable type named by the constructor review, including `SensorBadPixelsMapBox`, the `Vc1*` structures, `IroiInfoBox`, `AvsVideoSampleEntry` and `GpmfEntry`, and a lexical guard over every `Serialize` impl in `isobmff/src` that fails a type with neither an outside construction nor a reasoned allowlist entry (#4702, R6-5).
- Constructors for writable types that a crate outside `isobmff` could serialise but not build (their fields are private, or the struct is `#[non_exhaustive]`): `TemporalLayerEntry::new`, `Avs3AudioGaConfig::new`/`Avs3AudioGhConfig::new`/`Avs3AudioLlConfig::new` (each refuses a field wider than its bits with the shared `FieldOverflow`, the lossless one also a `sampling_frequency` that disagrees with the index) and `Ca3SpecificBox::new`, `GpmfStructureField::new`, `GpmfStructure::new`, `GpmfEntry::new`, `Jp2File::new`, `FreeformValue::new`, `CoverArt::new`, `Chapter::new` (refuses a title over 255 bytes), `KeyEntry::new`, `UdtaTextTranslation::new`, `UdtaText::new`, `Loci::new`, `Timecode::new`, `AlacWave::new` and `AvsVideoSampleEntry::new`. `tests/it/outside_construction.rs` builds them through the public API only, writes them and reads the parsable ones back equal (#4702, R6-5).
- `cenc::KeyIndexWidth` (`Narrow` 8 bits as Amd 1 prints `multi_subindex_IV`, `Wide` 16 bits as every conformance file and fresh GPAC 26.07 output carry it). The reader reads a multi-key `senc` at the width whose entries add up to the box's size (16 first, which is the sum of the `saiz` sizes), in the fragmented and the progressive path; a box that fits neither is read at 16 bits and reported (`Warning::KeyIndexWidthUnsettled` in a fragment, a `senc` table defect in a progressive track; `Damage` kind `MetadataUninterpreted`, `senc`), and `Mode::Strict` refuses a progressive file with it. The writer writes 16 (#4318).
- Fixtures `fixtures/mp4/cenc-interop/` (clips protected by Bento4, GPAC and FFmpeg) and tests: the protection boxes of every tool file rewrite byte-identically; our parse of `schm`/`tenc`/`senc` agrees field by field with Bento4 `mp4dump` and GPAC `MP4Box -diso` dumps; the W3C `cenc` initialization data Note's `pssh` example round-trips.
- `cenc::ItemEncryptionBox` (`ienc`, ISO/IEC 23001-7:2016/Amd 1:2019 8.3) as an `ItemProperty::Ienc`, with `IENC`; the MP4RA coverage table and the README count type it. `iaux` stays untyped (its syntax is not in the held pages).
- `cenc::KeyedSampleEncryptionBox`, `SENC_VERSION_MULTI_KEY` and `AUX_INFO_TYPE_PARAMETER_MULTI_KEY`: the version 1 `senc` of a multi-key `seig` group. The fragmented writer re-emits a multi-key fragment with its group descriptions, the version 1 `senc` and a `saiz`/`saio` pair carrying `aux_info_type_parameter` 1, so a multi-key protected stream repackages without keys (#4559). `FragmentKeyGroups` gains `keyed`. A track that mixes multi-key and single-key samples is refused with `Error::InvalidInput`.
- `fixtures/mp4/nal-video/` (44 files: the same AVC, HEVC and VVC streams muxed by GPAC, FFmpeg and Bento4) and `tests/it/nal_video_evidence.rs`: every file parses and writes back byte for byte; GPAC, Bento4 and the conformance suite's VVC dumps agree with every field; one-field changes of ours are read back by GPAC and Bento4 (in `tools/run-oracles.sh`) (#4548).

### Breaking

- `frag_layout::TrackFragmentLayout` gains `base_decode_time: Option<u64>`.
- `writer::TrackSetup` gains `further_entries: Vec<SampleEntry>` (the `stsd` entries after the first, which a fragmented init declares). `plan::MovieShell` gains `mdat_header: MdatHeaderForm` (new, `Compact`/`Largesize`/`ToEnd`). `frag_layout::SegmentIndexForm` gains `sap_type`. `frag_layout::MfraTrackForm::every_sync` is replaced by `entries: TfraEntries` (new, `FirstSync`/`EverySync`/`FragmentStart`) and `traf_number: Option<u32>`. `frag_offsets::MdatRange` gains `with_to_end`/`to_end`; `frag_layout::FragmentLayout` gains `truncated_to`. `box_types::BoxHeader` gains `for_payload_largesize`.
- `frag_offsets::FragmentSampleRange` gains `description_index: Option<u32>` (the `tfhd.sample_description_index` of the track fragment the sample belongs to).
- `SvcDependencyRangeBox`, `PriorityRangeBox`, `RectRegionBox`, `TierInfoBox` and `TierBitRateBox` are no longer `Copy` (they carry `trailing` bytes). (#4713)
- `writer::FileType` has no `Default`: a progressive file's brands depend on the boxes it carries, so its caller states them. `FileType::fragmented()` (major `iso6`, compatible `iso6`) is what a fragmented file this crate writes may state and is what `FragmentedWriter` and `Writer::init_segment` write; the old default listed `iso5` and `mp41` beside `iso6`, which the `default-base-is-moof` flag every fragment sets (not for brands earlier than `iso5`, Annex E.8) and the version 1 `trun` and fragment `sgpd` boxes it may carry (`iso6`, Annex E.9) exclude. Add `cmfc` or `dash` yourself where you follow those specifications (#4704).
- `reader::Warning::RepeatedTrackFragment`, `reader::Warning::DecodeTimeRegressed` (an informational `Damage` of kind `MediaUnitDamaged`, fourcc `tfdt`).
- `edit_timeline::TrackEdits` gains `duration` (the track's `mdhd` duration, `0` when unknown): a shift that leaves no room for the track's times (or an empty edit longer than the 64-bit timeline) resolves to no shift for the whole track with `EditFinding::ShiftNotRepresentable`, where it was applied to the first sample and dropped for the rest (#4704).
- `frag_offsets::sample_ranges_in_run_located` takes a `&dyn Fn(&TrackFragmentBox) -> DataOrigin` in place of its `external: bool`; `DataOrigin::{ThisFile, External, Identified(Option<u64>)}` is new, and `MdatRange` gains `with_identifier`/`identifier` (#4704).
- `plan::MovieShell::top_level_bytes` takes `ends_file: bool`: whether the writer places nothing after the carried boxes of `BoxPosition::AfterMdat` (only then may a to-end box keep its size-0 form).
- `cenc::MultiKeySampleInfo` gains `index_width: KeyIndexWidth` (the width it was read with, written back, so an 8-bit-index `senc` rewrites byte for byte; a built entry takes `Wide`) and `width_guessed: bool` (the box's size matched neither width; left out of equality). `KeyIndexWidth` is `Default` (`Wide`).
- `writer::SampleAux::multi_key` is `Option<Arc<MultiKeySampleInfo>>`.
- `cenc::ItemEncryptionBox` keeps its FullBox flags (`flags()`), written back.
- `edit_timeline::EditFinding::ShiftNotRepresentable`.
- `movie_fragment::aux_info_type_of` reads `aux_info_type` exactly when flag bit 0 is set in every version (a version 1 `saio` or `saiz` without the flag carries none; it was read as present).
- A `vvcC` record whose counts disagree (`ptl_present` against `ptl`, `sublayer_level_present` against `num_sublayers - 1`, `sublayer_level_idc` against the flags set) is `Error::InvalidValue` on serialise.
- `cenc::TrackEncryptionBox` gains `wire: Option<Box<TencWire>>`, the reserved bytes, FullBox flags and bytes after the layout of a `tenc`, carried as read so a rewrite is byte-identical (a built box writes zeros and no tail); the fuzz target `isobmff_codec_config_bodies` asserts the exact rewrite (#4642).
- `hint::RtpEntryChild::SchemeInformation` holds a `Box<ProtectionSchemeInfoBox>`, as `Mpeg2TsEntryChild` does, now that a `tenc` carries its wire bytes.
- `DownMixInstructionsBox::parse` (no sample entry to supply `baseChannelCount`) refuses a box whose coefficients are out of stream, where it used to drop their bytes; use `parse_body_with_base_channel_count` (#4642).
- `cenc::MultiKeySampleInfo::parse_at` takes the `KeyIndexWidth` of the IV key index.
- The CMAF brand view no longer checks anything and no longer cites ISO/IEC 23000-19: `cmaf_brands::CmafBrandFinding`, `CmafBrands::findings` and its `Damage` conversion are removed (no held document states where `cmfs`/`cmfl`/`cmff`/`cmfr` sit or what `minor_version` a structural major brand carries, and no tested writer writes either shape); `CmafBrandKind::is_segment_type_only` is `identifies_addressable_media_object` (#4548, #4649).

### Changed

- The `wvtt` entry's documentation cites the amended 14496-30 clause 6.5 class (`PlainTextSampleEntry` base, `vlab` recommended, `btrt` optional, in that order); parsing is unchanged: only `vttC` is required and every later child is kept in order (#4650).
- The CMAF brand roles and `registered::Brand` descriptions cite the MP4RA brand table, CTA-5001-E Tables 1 to 3 and the held ISO/IEC 23000-19 previews (Amd 1:2021 Table B.2 and B.7, Amd 1:2024 Annex O) instead of clause and table numbers of a committee draft (Annex O is a 2024 amendment, not part of the third edition; its brand table number is not held) (#4548, #4649).
- Tool-written CMAF and fragmented MP4 fixtures (`fixtures/mp4/cmaf-tools/`: GPAC, FFmpeg, Bento4) round-trip through the reader and writer; the two FFmpeg `mfra` files are listed with the reason (FFmpeg numbers the second track's `traf` 1, 14496-12:2026 8.8.10 numbers it 2) (#4548).
- The VVC items (`vvcC`, `vvnC`, the `vvc1`/`vvi1`/`vvs1`/`vvcN` entries, the VVC sample groups, track references and entity groups) no longer cite a clause of ISO/IEC 14496-15:2022 (not held; the cited clause numbers did not exist in that edition, #4649): they say they are grounded on evidence, verified against GPAC and FFmpeg output and MPEG's conformance files, with the field table in `private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`. `alte` cites 14496-15:2019/Amd 1:2020 clause 4.13. The sample groups, track references and entity groups are named only; their bodies are carried opaque (#4548, #4649).

### Fixed


- A rewrite lost the `tfdt` of a track fragment with no sample (the next fragment without one continues from it, so it moved back in time). `frag_layout::TrackFragmentLayout::base_decode_time` states the `tfdt` the source had; a caller passes it to `FragmentedWriter::set_base_decode_time` for a track it has no sample for. (#4704)
- The progressive writer panicked (`index out of bounds`) interleaving the chunks of a track whose index was not below the number of tracks that have chunks (a movie whose first track holds none). (#4704)
- A rewrite reproduces a fragmented init whose `stsd` holds several sample entries (a second one used by a fragment's `sample_description_index`), whose `stbl` states an empty `stss` or `ctts`, a `sidx` whose `SAP_type` is 0, a `tfra` that lists every fragment's first sample or numbers every `traf` the same, an `mdat` with a 64-bit `largesize` or a to-end header, and a fragment cut short by the end of the input (its layout is cut to the samples delivered, where it was refused). 28 of the 59 movie files that did not rewrite byte for byte now do; the other 31 are listed by class in the README. (#4704)
- The samples of a second `traf` for one track in a `moof` took the first `traf`'s `sample_description_index` (or the `trex` default) in place of the one their own `tfhd` states, so a rewrite whose recorded layout stated the second's refused to flush. (#4704)

- The fragmented writer refused a recorded fragment layout whose `tfhd.base_data_offset` lay further before its `moof` than the rewritten `moof` lies from the start of the file (`tfhd.base_data_offset leaves the 64-bit offset range`). The base is stated as 0 then and the runs' `data_offset` carries the distance. (#4704)

- The reader lost the samples of every `moof` queued ahead of a shared `mdat` except the last when the next `moof` arrived: it finished them all in one step and only the last was delivered, while the track's sample counter had already counted the others (a file read this way numbered its samples with a gap, and a rewrite renumbered them). Fragments finished together (by the next `moof`, or by the per-fragment `mdat` range allowance) are now queued and handed out in file order, none replaced. Before, the lost fragment's `tfdt` still moved the track's clock, so the next fragment without one was read at that far-future time (and written back at the time before it). (#4704)
- The fragmented writer started a `traf` with no base of its own at the end of the data it had placed; a reader starts it at the end of the previous `traf`'s data, which is that `traf`'s base when it holds no run, so a rewrite of a movie whose first `traf` states a base and holds no run did not read back. (#4704)

- The NAL sub-stream boxes in `nalu_substream` (`ldep`, `buff`, `svdr`, `svip`, `svpr`, `rrgn`, `tiri`, `tibr`, `mvra`) keep the bytes after their fields (`trailing()`) and write them back, and `mvcg` keeps the bytes after its last child box (`MultiviewGroupBox::trailing`); until now they were dropped. `svpr` is the two bytes its syntax states (it was read as four and the last two zeroed), and `mvcg`'s `output_view_id`/`start_view_id` entries read and write their six reserved bits where the syntax puts them. `MultiviewGroupRelationBox` keeps the header form of its `mvra` child (`relation_attributes_form`). A `vp08`/`vp09`/`av01`/AVS3 sample entry with a second configuration child writes that child back as it was read instead of as a copy of the first. Found by the `isobmff_registered_families` and `isobmff_codecs_4258` fuzz targets (#4713).
- A rewrite carries the unknown children of a track's `edts` and keeps its child order (#4716); a size-0 sample entry is judged as the explicit entry it is written back as, so a known four-CC with a body that does not parse is refused in strict mode and reported otherwise, where the rewrite of such a file was refused by the strict reader (#4704); a recorded layout with several `traf` for one track slices the track's samples per `traf` and writes each `traf` with its own, and the `mdat` follows (#4715).
- The progressive writer refuses a plan whose chunks name an `stsd` entry the track does not have (`Error::InvalidValue`), and the reader counts a track's entries from its own entry list rather than the typed `stsd` box, so a file the strict reader accepts cannot be written back as one it refuses (`isobmff_whole_file` crash-722066ff) (#4704).
- A `moof` with many `traf` boxes for one track took time quadratic in them (every `traf` resolved every `traf` of the track again, and handed out the track's samples once per `traf`): 40,000 of them in a 1 MB `moof` took 126 s in a debug build, and take 0.1 s. The track is resolved once and the repetition is reported once per track (`Warning::RepeatedTrackFragment`) (#4704).
- Tests: `whole_file_round_trip::every_movie_fixture_rewrites_identically_or_is_a_listed_class` rewrites every movie file of the public fixtures, the private fixtures and the MPEG conformance suite (read in place) and pins the 142 that do not come back byte for byte with where they differ; hand-built `free`/`skip`/unknown/`uuid` boxes between the known ones and trailing bytes are pinned the same way (#4704).
- A fragment whose `tfdt` states a decode time before the end of the track's previous fragment is reported (`Warning::DecodeTimeRegressed`) and keeps the time it states: a period restart and a splice do it legitimately (the DASH multi-period fixtures), so the reader does not move the fragment forward, as a comment claimed it did, and the samples go back with a report where they went back with none. The first fragment after a seek states its own time (#4704).
- A progressive track whose `stsc` names a sample description that is not in the `stsd` (index 0, or past the entries) is reported in best-effort mode (`description-index-repaired`) and keeps its samples read as the one description when the track has one; with several it is dropped with the report. `Mode::Strict` refuses it, past the entries as well as at 0 (#4704).
- A progressive track whose samples are never reached (the `imda` its sample entry addresses is not in the file) is reported as dropped samples when the walk ends, and is an error in strict mode, where it ended with no report (#4704).
- A fragmented seek through `sidx` lands on the fragment holding the time: the time is converted from the track's timescale into each index's own before it is compared (it was compared as it stood, so a `sidx` at 1000 Hz over a 90 kHz track sought 90 times too far); a file with an index in front of every fragment is walked index by index (the first index used to answer every seek with fragment 1), jumping over each indexed span; a nested index (`reference_type` 1) is followed to the index that names the `moof`; a time before the first reference takes the first fragment, one past the last takes the last. `Limits::max_remembered_indexes` of 0 still seeks through no `sidx` (#4704).
- A fragment whose sample entry references an `imda` (`imdt`, `snim`) is addressed from that box's payload as Table 6 of §8.8.7.1 says (condition C, every row): the base of a track fragment with no `default-base-is-moof` starts at the payload, an explicit `base_data_offset` is added to it, and an `imda` not walked yet places nothing (the run waits, then is reported) instead of resolving to the `moof`-relative offset, which dropped the fragment or, when it fell inside an earlier `mdat`, returned the wrong bytes. `snim` finds the `imda` whose identifier is the `mfhd` sequence number (#4704).
- The still-image `ItemReader` takes time linear in the bytes it is given: every item, `iloc` entry, `ipma` association, reference and group lookup goes through an index built once, where each was a scan of the item list (a 1.1 MB file of 20,000 items took 4.0 s, 50,000 items about 25 s; 50,000 items now read in well under a second). An item built from another item resolves on an explicit stack, so a chain of any length costs no call depth, and a slice of a resolved item is found by binary search (#4704).
- `Limits::max_items` now also bounds items first named by an `iref` or an `iloc` entry, the items the `ipma` tables name and the `grpl` groups and members; `max_references` bounds every `iref` target, not only the reference boxes; `max_properties` bounds the `ipma` associations; `max_item_ranges` bounds the ranges all items hold together (an item built from another repeats that item's ranges, so a chain grew the total quadratically). An item over the last bound loses its data and is reported as `ImageFinding::ItemDataDropped`; the others are `Error::LimitExceeded` (#4704).
- Rewriting a fragment under its recorded layout keeps a later `traf` that states no base (neither `base_data_offset` nor default-base-is-moof) addressed from the end of the previous `traf`'s data, so the output reads back.
- A VP sample entry (`vp08`/`vp09`) whose `vpcC` uses the extends-to-end or 64-bit size form is no longer typed (the typed entry wrote the explicit 32-bit size back, changing the bytes); it is carried (#4714).
- A movie whose tracks repeat a `track_ID` (ISO/IEC 14496-12:2026 §8.3.2, `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md` line 1581) is refused by `Mode::Strict` and the later track is dropped and reported in `Mode::Permissive`; the reader used to deliver both, and a fragmented writer built from that plan refused it.
- When a recorded-layout rewrite drops a `traf` and leaves one first whose base is the `moof` start, its first run now states a `data_offset` so the media is reachable.
- A carried top-level box that extended to the end of the source file keeps that form only when the writer places nothing after it: a progressive rewrite that puts `moov` after the media, and a fragmented trailer followed by an `mfra`, write its length instead of letting it swallow them.
- Rewriting under a recorded layout drops a `traf` the movie never declared a track for (the reader reports it as `Warning::UndeclaredTrack` and delivers none of its samples) instead of refusing the whole flush. New: `FragmentLayout::without_undeclared`.
- A trailing `mfra` rewritten from a recorded version-0 `tfra` widens that `tfra` to version 1 when a time or `moof` offset no longer fits 32 bits, instead of failing the trailer.
- Rewriting a fragment under a recorded layout that lists a `traf` for a track with no samples in the flush writes that empty `traf` instead of refusing with "layout does not cover this flush's track set" (#4715).
- A fragmented file that carries `senc` (a CENC fragment read with its recorded layout) rewrites through `FragmentedWriter::set_fragment_layout`: the carried protection boxes are reproduced, not refused as "new CENC aux" and not re-derived on top.
- `ItemPropertyAssociationBox::parse` returns a typed error, not an index-out-of-bounds panic, for an `ipma` entry that ends at its `item_ID` (no `association_count` byte).
- An `stsd` entry that states more than the table holds (or runs to the end with `size == 0`) is carried into a rewrite with an explicit size equal to the bytes present and its `uuid` usertype kept; it was carried with `size == 0` (legal only for a last top-level box) and without the usertype. Verified by walking the carried entry with `BoxIter` (`tests/it/stsd_entry_overrun.rs`).
- A multi-key `senc` whose size matches neither key index width is reported as `Degraded` damage (it was `Informational`), and its entries are marked `width_guessed`; a decryption refuses them.
- `protect_media_segment` rejects a `traf` that already carries the multi-key `saiz`/`saio` pair (`aux_info_type` 0, parameter 1), as it does a CENC-typed pair.
- The fragment writer writes `saiz` in its 16-bit (version 1) or 32-bit (version 2) form when a sample's auxiliary information exceeds 255 or 65535 bytes, as ISO/IEC 14496-12:2026 8.7.8.2 states it (held page); it refused the sample. Our reader and demuxer read the form back; GPAC 26.07 and Bento4 1.6 do not (they read the first width only).
- `dmix` `serialized_len counted `targetChannelCount` coefficients per out-of-stream instruction, not the `targetChannelCount * baseChannelCount` it wrote, so the length disagreed with the bytes whenever the base had more than one channel (#4642).
- `tlou`/`alou` keep the bytes after the layout's last entry, so a box longer than its layout is rewritten whole (#4642).
- `TrackEncryptionBox` wrote a `default_constant_IV` beside a non-zero `default_Per_Sample_IV_Size` (a box GPAC reports as having extra bytes, and that does not parse back to what was written). A constant IV is now present exactly for a protected track with size 0; `serialize_into` refuses any other combination.

### Changed

- Module docs and comments no longer cite clauses of ISO/IEC 23001-7 whose pages are not held: they say which parts follow the held Amd 1 pages, which a published free document (W3C `cenc` initialization data Note, AV1 ISOBMFF binding 1.3.0), and which are verified against MPEG conformance files, Bento4 and GPAC.

### Fixed

- A multi-key `senc` entry always carries its 32-bit subsample count, as the version 1 syntax prints it, whatever the FullBox flags say (`MultiKeySampleInfo::parse_at`, `encoded_len` and `write_into` lose their `use_subs` argument).
- A single-key `seig` entry with no per-sample IV reads a constant IV that exactly fills the entry even when `isProtected` is 0, and `SampleEncryptionGroupEntry::new` keeps a constant IV given with a zero IV size whatever `isProtected` says, as Amd 1 clause 6 states it.
- The `seig` and multi-key `senc` documentation cites ISO/IEC 23001-7:2016/Amd 1:2019 for what it covers; the 16-bit key index before each IV, which the amendment prints as 8 bits and every conformance file as 16, is recorded as a resolved disagreement.

- `avcC` (`AVCConfigurationBox::reserved`, `AvcCReserved`), `vvcC` (`VvcConfigurationBox::reserved`, `VvcCReserved`, covering the record, each NAL array and the `VvcPTLRecord` padding), `chnl`, `dmix` and the loudness boxes (`tlou`, `alou`) carry their reserved bits as read, so a file whose writer left them other than the clause's value is rewritten byte for byte; a built box writes the clause's value (#4642).
- `esds`: `DecoderConfigDescriptor::reserved` carries the reserved bit after `upStream` as read (#4642).
- `vpcC` and `dOps` have no reserved bits inside the layout their specifications define, so there is nothing to carry (#4642).
- Refusal tests cover the remaining sites #4635 changed from masking to refusing: `avcC` and `tran`, every `vvcC` field, `esds` and `iods`, `iloc` field sizes, `padb`, the hint boxes and RTP packet fields (#4622). `iloc`, `tssy` reserved bits and the sample-group `subs` reserved byte cannot hold an over-range value through the public API, so they have no refusal case.

- Tests cover the checked-width refusal of `hvcC` `bit_depth_chroma_minus8`, `tenc` crypt/skip blocks, Dolby Vision profile and level, and `ddts` fields (#4622).
This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Breaking

- `dvb_file::Accuracy::ApplicationNoMaximum` carries an `ApplicationNoMaximumValue` (4 to 7) and `ApplicationWithMaximum` an `ApplicationWithMaximumValue` (10 to 15), both `ApplicationValue` with a checked `new`, so an arm cannot hold a value of the other class; `Accuracy::from_value` still builds either (#4642).
- `esds::DecoderConfigDescriptor` gains a public `reserved` field; a literal needs `reserved: ReservedOnes::FILL`, or use `DecoderConfigDescriptor::new` (#4642).

### Added

- `plan::MovieShell::leading_mdats` records the whole `mdat` boxes of a movie that is not fragmented that sit directly before the `mdat` holding its first chunk (no chunk addresses them); `Layout::with_leading_mdats` and `ProgressiveWriter::leading_mdats` write them back, so a rewrite is byte-identical (#4593).
- `frag_layout::FragmentLayout::between` records the boxes between a media-first fragment's `mdat` and its `moof`; the writer places them there, not before the `mdat` (#4593).
- `registry::BoxDefWith` and `BoxRegistry::register_with`/`register_with_override`: a third-party box whose parse needs a caller-supplied bound (a nested container, a counted table) implements `ParseWith` over the reader's `Limits` and registers beside the plain `BoxDef` path; serialize, round-trip and the opaque fallback are unchanged (#4606).
- `EmsgBox::is_update` and `is_repetition` with `EMSG_FLAG_UPDATE`/`EMSG_FLAG_REPETITION`: the sixth edition of ISO/IEC 23009-1 (5.10.3.3.4) gives `emsg` `flags` bits 0 and 1 meanings; the docs called the field mandated zero.
- The DASH brands `miss`, `dums` and `cari` (ISO/IEC 23009-1:2026 Table 1); the DASH brand labels cite the 2026 edition.
- `init_segment::protect_sample_entry_with_sinf` wraps a sample entry around a `sinf` box carried as given, for a protection scheme this crate does not implement (#4599).
- `edit_timeline`: `resolve_edit_list` and `resolve_movie_edits` turn a track's `elst` (ISO/IEC 14496-12:2026 §8.6.6) into one presentation shift in media ticks (leading empty edits, less the media time the first media edit starts at), measured across a movie's tracks so no track starts before the stored origin. What the shift cannot express is an `EditFinding` (convertible to a `Damage`), never a refusal (#4577).

### Fixed
- A `stsd` entry stating a 64-bit `largesize` the table cannot hold (`size == 1`) was read as a clean entry by a strict read and carried into the plan with a header the bytes do not match, so the progressive writer refused the plan (`isobmff_whole_file` crash). A strict read now refuses it; a permissive read reports it and carries the overrunning last entry as running to the end (`size == 0`).
- `hvcC` (`HEVCDecoderConfigurationRecord`) refuses a field wider than its bits (`general_profile_space`, `general_profile_idc`, `min_spatial_segmentation_idc`, `parallelismType`, `chroma_format_idc`, both bit depths, `constantFrameRate`, `numTemporalLayers`, `NAL_unit_type`) and a `lengthSizeMinusOne` outside 0, 1 and 3 with a typed error instead of masking it, so a record `parse` refuses can no longer be written (#4615).
- The same masking is removed from every other serializer that packed a field with `& MASK` or a bare shift: `av1C`, `avcC` (`lengthSizeMinusOne`, `tran`), `tenc`, `ddts`, `dvcC`/`dvvC` (`pack_config_word`), `dfLa`, `aedb`, `iloc`, `esds`/`iods` descriptors, the hint boxes (`tssy`, `tsti`, section and RTP packet fields), `padb`, `subs`, `vvcC` (its writer now relies on the checked bit writer), the multiview and `ster` reserved runs and the LCT header; an over-range value is `Error::FieldOverflow`.
- The `hvcC` box keeps the bytes after its last NAL array (`HEVCConfigurationBox::trailing`) and writes them back (#4622).
- The 3GPP `rtng` and `clsf` boxes read and write the language word after the entity, criteria and table fields, as Tables 8.7 and 8.8 of TS 26.244 lay them out; `language()`, `rating_entity()`, `rating_criteria()`, `classification_entity()` and `classification_table()` returned the wrong bytes before. The language word is written through `fit_mask` (a value above 15 bits no longer clobbers the pad bit) (#4616).
- `dac3` and `dec3` carry their reserved bits (`Ac3SpecificBox::reserved`, `Ec3Substream::reserved`) so a box whose reserved bits are set is written back byte for byte (#4619).
- `dec3` refuses a substream whose `chan_loc` disagrees with `num_dep_sub` instead of writing zero or dropping it (#4622).
### Breaking
- `Ac3SpecificBox` (no longer `Copy`), `DtsSpecificBox`, `OpusSpecificBox`, `Vp9ConfigurationBox`, `FlacSpecificBox` and `MHADecoderConfigurationRecord` gain a public `trailing` field holding the bytes after the layout the box defines, and `AVCConfigurationBox` and `VvcConfigurationBox` keep them privately (`trailing()`, as `HEVCConfigurationBox` does), so a body longer than its layout is rewritten byte-identically instead of losing its tail (#4630). `AVCConfigurationBox` can no longer be built as a struct literal: use `AVCConfigurationBox::new`. `DtsSpecificBox` also gains `reserved`, the five reserved bits of its flags byte, carried as read (a literal needs `reserved: Default::default()`). `AVCDecoderConfigurationRecord` and `VvcDecoderConfigurationRecord` implement `ParsePrefix`, which reports the bytes the record took.
- `init_segment::SampleEntryVariant::Avc1` holds a `Box<AVCSampleEntry>`, like every other large entry (#4630).
- `dvb_file::Accuracy::ApplicationNoMaximum` and `ApplicationWithMaximum` carry a `broadcast_core::reserved::FieldValue<4>` instead of a `u8`; build the value with `Accuracy::from_value` (#4632).
- `Ac3SpecificBox` and `Ec3Substream` gained `reserved` fields (a literal needs `reserved: Default::default()`), and `dovi::pack_config_word` returns a `Result`.
- `codec_entry::EntryChild` and `registry::RegisteredBox` are sealed, and `box_support::SerializeBox` and `box_support::serialize_container` are crate-private. `BoxDef` stays open as the `BoxRegistry` plug-in contract and says so.
- `plan::MovieShell` gained `leading_mdats`, `frag_layout::FragmentLayout` gained `between` and `writer::Layout` gained `leading_mdats`; a literal of any of them needs the new field (#4593).
- `registry::BoxRegistry::parse` and `parse_children` take the reader's `&Limits` (a plain `BoxDef` ignores it), so a `BoxDefWith` box is bounded by caps the caller already supplied (#4606).
- `BoxType`, `ObjectTypeIndication`, `StreamType`, `AvcSps`, `AvcPps`, `AvcSpsExt`, `AvcNalUnit` and `HevcNalUnit` keep their field private: `BoxType::from_bytes` / `get()`, `ObjectTypeIndication::new` / `get()`, `StreamType::new` / `get()`, and for the NAL unit types `new(Vec<u8>)`, `get() -> &[u8]`, `into_inner()` and `From<Vec<u8>>` replace the tuple constructor and `.0`.
- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `TrackId` and `ByteRange` are deleted: use `broadcast_core::ids::TrackId` and `broadcast_core::range::ByteRange` (`offset()`, `len()`, checked `end()`). A box whose declared range ends past the largest 64-bit offset is an `InvalidValue` error. Writing a PTL into a short buffer is `OutputBufferTooSmall`.
- `plan::MovieShell` gained `media_lead` (the `mdat` bytes before the first chunk any track addresses, as a source range) and `plan::BoxPosition` gained `BeforeMoov` (a box between the progressive `mdat` and the `moov` of a movie with `mvex`, which the reader used to attach to the first fragment); a `MovieShell` literal needs the new field. `writer::Layout` gained `media_lead` with `Layout::with_media_lead(len)`, and `ProgressiveWriter::media_lead(bytes)` writes the slack back: a layout that reserves a lead and never writes it fails `finish` (#4526).
- `frag_layout::FragmentLayout` gained `media: MediaPlacement` (`AfterMoof`, `BeforeMoof`): a literal needs the new field. The reader records `BeforeMoof` for a fragment whose samples all sit before its `moof`, and the fragmented writer then writes `mdat` then `moof` with the run offsets recomputed, so a hybrid file whose fragments are written media first (MPEG conformance `10_fragments.mp4`) is rewritten byte for byte instead of refused with `InvalidInput` (#4526).
- `sample_groups::CompactSampleToGroupBox::mapping` (an unbounded expansion) is removed: `mapping_with_limit(max_samples)` is the one lookup (#4583).
- `frag_layout::RunLayout` gained `sample_flags` and `frag_layout::MfraTrackForm` gained `every_sync`, and `writer::Layout` gained `fragments_follow`; a `RunLayout` or `MfraTrackForm` literal needs the new field, and `Layout` is built with `Layout::new` (#4293).
- `writer::SampleAux` gained `encryption_group` (the `seig` entry that replaces `tenc` for the sample); a literal needs the new field, and the reader fills it on `SampleRef::aux` (#4318).
- `Error::LimitExceeded` is the shared `broadcast_core::error::LimitExceeded { what, limit, value }` (a tuple variant) instead of a local `{ what, limit }`, so a caller reads which value passed which limit from one type across the workspace; its message is the shared one (#4489).
- `StillImage::data_bytes` and `StillImage::reemit_into` are deleted: they took the whole file as a slice. A caller streams the item's `data_ranges()` and applies `reemit_plan()` over whatever source it reads ranges from; `test_harness::still_image` holds the whole-slice bridges for tests. The `bounded_input` guard now fails a public function taking `source: &[u8]` (#4331).
- `ProgressiveWriter::header` and `finish` take `&mut self` and hand the `moov` over by value (`Cow::Owned`), so the writer keeps no copy and a consumer that needs owned bytes (transmux's `ProgressiveMuxStage`) copies nothing: a progressive write of a million samples leaves 8.3 MB live (plan 4.0 MB plus one 4.4 MB `moov`) instead of 12.7 MB. The `moov` is taken once (#4360).
- Every bound is the caller's (#4377): `Limits` has no `Default` and no `with_*` builders or accessors: its fields are public and a `Limits` is built by naming all of them, including the new `max_zero_width_trun_samples`, `max_remembered_indexes`, `max_carried_box_bytes`, `max_resync_scan_bytes`, `max_mdat_ranges_per_fragment` and `max_top_level_boxes`. `ReaderConfig` and `ItemReaderConfig` have no `Default`: `ReaderConfig::new(limits)` / `ItemReaderConfig::new(limits)`. `ReaderConfig::{with_carried_boxes, with_resync_scan_limit, carried_boxes, resync_scan_limit}` are gone (the numbers moved into `Limits`; `max_carried_box_bytes: 0` keeps no top-level box). `DEFAULT_*` constants and `movie_fragment::MAX_ZERO_WIDTH_TRUN_SAMPLES` are deleted. `SamplePlan::to_owned_plan` takes the caller's `&Limits`.
- The `Parse` entry points of the boxes that need a bound (`MovieBox`, `TrackBox`, `Udta`, `Meta`, `Ilst`, the fragment boxes) cannot carry one: they bound byte counts by the slice itself and recursion by a fixed stack-safety depth; a caller that holds a limit uses the `*_with_limits` / reader paths.
- `FragmentedWriter::with_mfra`/`with_sidx` take `Option<usize>` (the index window in fragments, `None` for no index) and `set_index_layout` takes the window as a second argument: the caller bounds the fragments an index is built over, the oldest fall out of it and are counted, and the unbounded combination cannot be requested (#4356).
- `FragmentedWriter` kept a record per flushed fragment forever, even with no `sidx`/`mfra` requested. It now keeps nothing unless an index form is set, and only the caller's window when one is (#4356).
- `wire::Writer` calls name the field they write (`Writer::u32(value, what)`), so a short output reports it in `OutputBufferTooSmall.what`.
- `UnsupportedVersion::found` (the shared error kind its error type carries) is `u32`, and `OutputBufferTooSmall` has a `what` field.
- The reader no longer copies the top-level boxes outside `ftyp`/`moov`/`mdat`
  (`free`, `skip`, `uuid`, unknown boxes, a file-level `meta`) by default: a
  demux reads only their headers, so their count no longer grows what it holds.
  A rewrite that must reproduce them asks for them with
  `ReaderConfig::with_carried_boxes(Some(budget))`; the carried bytes stop at
  that budget, a box past it is reported as the new
  `Warning::CarryBudgetExceeded` (`Error::LimitExceeded` under `Mode::Strict`),
  and the plan's `MovieShell::top_level` and a fragment's `layout.before` hold
  only what was carried. 64 trailing 1 MiB `free` boxes held 67 MB before, 18 KB
  in a plain read and 3.2 MB under a 4 MiB budget (#4326).
- The hint statistics boxes (`TrpyBox`, `NumpBox`, `TpylBox`, `DmedBox`, `DimmBox`, `DrepBox`, `TotlBox`, `NpckBox`, `TpayBox`, `PmaxBox`, `DmaxBox`, `TminBox`, `TmaxBox`, and the other boxes of the three statistics macros), `MaxrBox` and `PaytBox` are plain boxes: their `version()` and `flags()` accessors are removed (#4319, #4470).
- `IndexInaccuracy::parse_prefix` is the `broadcast_core::ParsePrefix`
  implementation.
- `item_reader::HDLR` and `metadata::meta::HDLR` are removed: the `hdlr`
  four-CC is `init_segment::HDLR`.
- `MovieHeaderBox::timescale` and `MediaHeaderBox::timescale` are
  `Option<Timescale>`: the box layer carries a wire `timescale` of 0 as `None`
  and writes it back byte for byte (it refused the whole box, and with it the
  `trak`/`moov`), and `raw_timescale()` returns the wire value. The meaning check
  moved to the users: the reader drops a track whose `mdhd` timescale is 0 with
  a dropped-track report (`Mode::Strict`: the same `InvalidValue` error), and
  reads a zero `mvhd` timescale as 1 with `Warning::ZeroMovieTimescale`.
  `ser_timescale` takes `&Option<Timescale>` and serialises 0 for `None`. The
  `emsg` and `sidx` timescales still refuse 0 at parse (#4302).
- `quicktime::AudioChannelLayoutAtom::new` takes a `ChannelLayoutTag` and a
  `ChannelBitmap`; `channel_layout_tag()` returns the typed tag (`.value()` is the
  word), `reserved1()` is `channel_bitmap()`, `reserved2()` is
  `declared_description_count()`, and `descriptions()` returns typed
  `AudioChannelDescription` records instead of bytes (the bytes after the last whole
  description are `trailing()`). `Warning` has the new variant `ChannelLayoutTruncated`.
- `visual_ext::ColourInformationBox` has a new public field `nclc`
  (`Option<NclcColourInfo>`); a struct literal must set it. The seven TN2162
  raw-video codes now parse as `SampleEntryVariant::QuickTimeVideo` instead of
  an opaque entry, and an `alis` self-reference entry as `DataEntry::Alias`
  instead of `DataEntry::Other`.
- A QuickTime `full` `colr` used to serialize without its seven `nclx` bytes;
  it now writes them back (a fix, listed here because the output changes).
- Best effort is now the default for **both** readers: `Mode::Permissive` is
  the default of `Reader`/`ReaderConfig` and `Mode::Strict` is the explicit
  opt-in a validator asks for. A caller that relied on strict-by-default must
  call `with_mode(Mode::Strict)` (`media-doctor` does).
- The readers publish the workspace's one report instead of their own
  vocabulary: `Reader::step` yields `Step::Damage(Damage)` where it used to
  yield `Step::Warning(Warning)`, and `DriverStep::Warning`/`Advance::Warning`
  are now `Damage`; `ItemReader::step` gains `ItemStep::Damage`.
  `reader::Warning`, `image_brands::ImageFinding` and
  `image_brands::BrandFinding` stay as the typed detail and convert with
  `to_damage()`/`From`, which is where the four-character code, byte range and
  recoverability of each report are decided.
- `ItemReaderConfig` is no longer `Copy` (it carries a `DamagePolicy`);
  `Clone`/`PartialEq`/`Eq` remain.
- `Reader::step` ends with `Error::InvalidInput` when a file carrying media
  states no track at all, or carries a `moov`/`moof` nowhere. A still image and
  a file of type declarations alone still finish with `Step::Done`.
- `reader::Warning::UndeclaredTrack { track_id, offset }`: a `moof` carried a
  `traf` for a track the `moov` never declared, so its samples are left out.
  One warning per such `traf`, at the fragment. Previously a silent skip.
- `multiview`: the multiview view-attribute boxes with a defined syntax —
  `ProfileLevelAttribute` (`prfl`/`levl`), `ViewArrayOrder` (`ilvi`/`elvi`),
  `RectangularViewArray` (`rtvi`), `MultiviewSceneInfoBox` (`vwdi`) and
  `MultiviewInformationBox` (`mvci`). `geom`, `plvi` and `spvi` are pinned as
  not applicable: the attribute table states their syntax as Unspecified.
- `nalu_sample_entry::NaluVideoSampleEntry`: the NAL-unit video sample entries
  (`mvc1`…`mvc4`, `svc1`, `svc2`, `svcM`, `mvd1`…`mvd4`, `a3d1`…`a3d4`,
  `hvc2`/`hev2`, `hvt1`, `lhv1`, `lht1`) as one type over the standard visual
  fixed fields, dispatched from `stsd`.
- `image::JpegConfigurationProperty` (`jpgC`), typed both as an item property
  and as a sample-entry box, and `image_sequence::MjpegSampleEntry` (`mjpg`)
  with its `jpeg_configuration()` accessor. `image_sequence::
  AuxiliaryTypeInfoBox` (`auxi`) and the `evir` item reference join the typed
  tables.
- `Av1SampleEntry::codec_type`: the AV1 entry records its four-CC so the Dolby
  Vision `dav1` code can use it (`dva1`/`dvav` join the AVC entry's dispatch).
- The hint statistics boxes and `PaytBox` no longer carry `version()` or
  `flags()`: the clause gives them no version or flags word (#4298).
- `HEVCConfigurationBox` has a private field (the reserved bits), so it is built
  with `HEVCConfigurationBox::new`, not a struct literal (#4304).
- `cenc::ProtectionSchemeInfoBox::original_format` is an `Option`: it is `None` for
  a `sinf` that carries no `frma` (#4305).
- `Av1SampleEntry` gains a public `codec_type` field; a struct literal must
  name it (`av01`).
- `scheme::RestrictedVideoSampleEntry` (`resv`) and
  `RestrictedAudioSampleEntry` (`resa`), and `subtitle_entries::
  TextSubtitleSampleEntry` (`sbtt`, §12.6.3): the restricted sample entries
  keep the base class and expose `restricted_scheme()`; `sbtt` carries its two
  null-terminated MIME strings.
- `transform::TransformSampleEntry` and `IncompleteAudioSampleEntry`: the
  protected (`encf`/`encm`/`encp`/`encs`/`enc3`) and incomplete
  (`icps`/`icpp`/`icpm`/`icp3`/`icpv`/`icpa`) entries, each keeping the base
  class's fixed bytes and the appended `sinf`/`cinf` verbatim, with typed
  accessors for the transform box. `TextMetaDataSampleEntry` accepts `enct`
  and `icpt`, and `XmlSubtitleSampleEntry` records its four-CC so it can carry
  `encu`.
- `hint::RtpoOffsetBox` (`rtpo`), `hint::RolloverCounterBox` (`sroc`) and
  `hint::ObjectDescriptorBox` (`tOD `), the last reusing the `tPAT`/`tPMT`
  section-box definition and joining the MPEG-2 TS entry's typed children.
- `subtitle_entries::XmlSubtitleSampleEntry` gains a public `codec_type`
  field: the entry's four-CC is now carried instead of being rewritten as
  `stpp`, so a protected `encu` entry round-trips. A struct literal must name
  it (or start from `new`).
- `subtitle_entries::XmlSubtitleSampleEntry` gains a public `trailing` field:
  the bytes after its last complete child box — a header cut short by the
  entry's own size, or a region too small to frame one — are carried instead of
  being dropped on a rewrite. A struct literal must name it (or start from
  `new`).
- `threegpp`: the 3GPP TS 26.244 code points — `ThreeGppAudioEntry`
  (`samr`/`sawb`/`sawp`/`sevs`, with `AmrDecoderSpecificBox` and
  `AmrwbPlusDecoderSpecificBox`), `H263SampleEntry` and
  `H263DecoderSpecificBox` (`s263`/`d263`), `CvoSampleEntry` (`3gvo`),
  `ThreeGppSimpleEntry` (`3glo`/`3gor`), the fragment adjustment boxes
  `tfad`/`tfma`, `ServiceProtectionDescriptionBox` (`spdb`),
  `ApplicationDataUnitInfoBox` (`3gau`), and the user-data boxes
  `clsf`/`coll`/`kywd`/`rtng`/`urat`/`thmb`/`orie` (the last with the 1-bit
  `Pan_indication` packed as the table states). All are reachable from
  `sample_entry_variant` and `metadata::UdtaChild`.
- `quicktime::QuickTimeVideoEntry`: every registered QuickTime video sample
  description (`apco`/`apcs`/`apcn`/`apch`/`ap4h`/`ap4x`, `jpeg`, `SVQ1`,
  `h263`, `png`, …) as one type over the standard 78-byte video description,
  dispatched from `stsd`, with child atoms kept verbatim; the QuickTime sound
  entries `QDM2`/`QDMC`/`Qclp`/`agsm`/`vdva` join `SoundEntry`'s dispatch.
- `subtitle_entries::C708` and `ClosedCaptionSampleEntry::codec_type`/
  `with_codec_type`: the CEA-708 closed-caption video sample description, the
  same structure as `c608` (QuickTime File Format, "Closed captioning sample
  description").
- `visual_ext::ColourType::Full`: the QuickTime `full` colour type, whose body
  is the `nclx` parameter block with the full-range flag set.
- `quicktime::PreloadBox` (QuickTime track loading settings, `load`), surfaced
  as `reader::TrackInfo::preload`.
- `compressed::CompressedBox`: the four compressed top-level boxes `!mov`,
  `!mof`, `!six` and `!ssx` (ISO/IEC 14496-12:2026 §8.16), one definition over
  the replacement-type map, with the payload and header form kept verbatim.
- `segments::TrackTypeBox` (`ttyp`, §8.3.5): the track brand list with
  `FileTypeBox` payload syntax.
- `metadata::Itunsmpb` and `Metadata::itunsmpb`: the iTunes `iTunSMPB`
  freeform item's priming, padding and original sample count, parsed from its
  hex text (a de-facto format, cited in the module). The typed view borrows
  nothing; the item itself still round-trips byte for byte.
- `sample_groups::GROUPING_TYPE_PROL` and `SgpdEntry::Prol`: the audio
  pre-roll sample group description (§10.1), with `SgpdEntry::pre_roll_samples`
  reporting a negative `roll` or positive `prol` distance as the decoder
  pre-roll it states.
- `reader::TrackInfo::pre_roll`: the track's decoder pre-roll requirement in
  samples, from its `roll`/`prol` sample group (§10.1); and
  `reader::TrackInfo::itunsmpb`: the file's iTunes gapless facts, a per-track
  item taking precedence over a movie-level one that applies only when the
  file has one audio track.
- **Every reserved or fixed field the box audit reached is now carried.** The
  movie, track and media headers (`MovieHeaderBox` `reserved`/`pre_defined`,
  `TrackHeaderBox` `reserved`/`reserved_2`/`reserved_3`, `MediaHeaderBox`
  `quality`, `SoundMediaHeaderBox` `reserved`), `SegmentIndexBox`
  `reserved`, `TrackFragmentRandomAccessBox` `reserved_widths`,
  `MovieFragmentHeaderBox` `version`/`flags`, `TrackFragmentHeaderBox`
  `version`, `MediaDataBox` `largesize`/`to_end`, `Av1ConfigurationBox`
  `reserved`, `ImageRotation`/`ImageMirror` reserved bits, and the item entry's
  final-string terminator hold what the file said instead of being rewritten.
  A struct literal must state the new fields (`Default::default()` is the
  spec-fill). Version bytes the headers used to normalise to 0/1 are carried
  too.
- **One opaque-child carrier.** `isobmff::sample_entries::OpaqueBox` is gone:
  the sample entries' `extra_boxes` are `box_support::OpaqueBox` like every
  other container's, so a child written with `size == 0` or `size == 1` +
  `largesize` keeps that form instead of being normalised to the compact one.
- **`subs` version 2 and `ssrt` carry every bit of their wire state.**
  `SubsampleProperties` gains a `reserved` field for the two reserved bits of a
  version-2 `subs` property byte (three in an `ssrt` entry),
  `SubSampleInformationBoxV2` gains `reserved` for the six after
  `is_short_ref`, and `SubSampleReferenceTableBox` gains `version`, which was
  hard-coded to 0 on write. A struct literal must state them (parsed values
  carry them already).
- **A structural box carries the bytes its declared table does not account
  for.** `DataReferenceBox`, `SampleDescriptionBox`, `SampleSizeBox`,
  `SampleAuxInfoSizesBox`, `SegmentIndexBox`, `TrackFragmentRandomAccessBox`,
  `ItemPropertyAssociationBox`, `TrackFragmentHeaderBox`,
  `TrackFragmentRunBox` and `ChannelLayoutBox` gain a private `trailing`
  field: bytes after the box's last declared field are kept verbatim and
  written back, so the round trip is exact and the reader still gets the
  table. A declared count or size that runs past the box is still a typed
  error, as is a FullBox version the crate does not model. Build one through
  its `new` (and `with_trailing`), and read the carried bytes through
  `trailing()`; a struct literal can no longer name every field.
- **Sample entries keep every parsed byte on a rewrite.** The audio sample
  entries (`Mp4aSampleEntry`, `Ac3SampleEntry`, `Ec3SampleEntry`,
  `Ac4SampleEntry`, `OpusSampleEntry`, `FlacSampleEntry`, `MhaSampleEntry`,
  `DtsSampleEntry`) and the `stpp`/`wvtt` subtitle entries gain a
  `reserved: [u8; 6]` field carrying the `SampleEntry` `reserved[6]` block
  instead of rewriting it as zeros. `SoundEntry`, the audio entries and
  `TimecodeEntry` gain a `trailing: Vec<u8>` field: a child whose declared size
  runs past the entry is kept verbatim there rather than being shortened and
  re-emitted with the clamped length. A sample entry written with `size == 0`
  stays opaque, and a stub shorter than its declared size is a typed error.
  Construct a new entry with the type's `new`/builder (or set `reserved` to
  zeros and `trailing` to empty), not a struct literal. `UdtaText` gains a
  `plain_nul_terminated` field: a plain `udta` text atom (one without the `©`
  prefix) is a NUL-terminated string, and a source that omitted the NUL no
  longer gains one on a rewrite.
- **The HEIF 2025 boxes carry their whole wire state.** `CodingConstraintsBox`
  carries the 26 `reserved` bits after `max_ref_per_pic`, each
  `RegionAnnotationAssociation` the five bits before its
  `annotation_container_type`, each `ColourFormatInput` the seven bits before
  its `is_packed_flag`, `StereoAggressor` the `sub_type_present` bit (a
  signalled-but-empty URI no longer loses its bit and terminator), and
  `RegionSampleEntry` its `reserved` block, sibling children and any child
  bytes a walk cannot represent, so an `rgan` entry no longer rewrites its
  reserved block or re-frames a truncated tail. `RegionSampleEntry::new` is a
  plain `fn`. An `md5i` stating a non-zero `version` no longer parses, and a
  clause-6.5 property whose FullBox `version`/`flags` the clause fixes at zero,
  or whose body runs past its last field, is a typed error instead of being
  rewritten without them. `ColourFormatEnhancement::serialized_len` reports the
  byte its `serialize_into` writes.
- **`StillImage::tone_map_inputs` returns `ToneMapInputs`**: the base and gain
  map items plus the typed gain map metadata when the body carries the modelled
  layout. Callers that destructured the old pair use `ToneMapInputs::base` and
  `ToneMapInputs::gain_map`.
- `nalu_types::HevcNalArray` gained a `reserved` field: real files (libheif)
  set the bit the `hvcC` array header declares reserved, and dropping it made
  a HEIF item property fail the byte-exact round trip. `HevcNalArray::new`
  keeps writing 0; a parsed array keeps the bit it read.
- The wire-format contract types now come from `broadcast-core`.
- `registry::BoxDef` and `registry::RegisteredBox` require `Send + Sync`, so a `Reader` holding registered values can cross threads (a tokio task) and one registry can serve many readers.
- `writer::FragmentOptions` gains `layout` and `position`, `writer::FragmentTrack` gains `trex`, and `writer::Fragment` gains `moof_offset`.
- `writer::FragmentedWriter::trailer` appends the regenerated `mfra` when the index layout asks for one.
- `Error::QuickTimeOnly` and `SampleEntryVariant::is_quicktime_only` are
  removed: every QuickTime sample entry this crate parses now serialises.
- `FileType` gains `emit_ftyp`; `TrackSetup` gains `gmhd` and `references`;
  `VisualSampleEntryFields` gains `reserved`, `pre_defined_and_reserved` and
  `trailing`; the AVC, HEVC and VVC sample entries gain `config_position`.
- `MediaInformationBox` gains `nmhd`, `hmhd` and `vvhd` fields, and
  `SchemeInformationBox` gains `spki`. A downstream struct literal of either
  must list the new field (`MediaInformationBox::new` and the parsed tree set
  it). `SampleEntryVariant` gains `Metx`, `Text`, `Urim` and `Mebx` (the enum
  is `#[non_exhaustive]`, so only a match needs a catch-all).
- `TrackInfo` gains `media_header` and `subtracks` (`#[non_exhaustive]`).
- `Metadata::item` is renamed `Metadata::get`.
- `SampleRef` carries CENC per-sample data in `aux` (`Option<SampleAux>`), so
  it is no longer `Copy` (it stays `Clone`); `SampleRef::aux` is `None` for a
  progressive sample and for a constant-IV track.
- `frag_offsets::FragmentSampleRange::{start, end}` are `u64` as on the wire,
  `frag_offsets::MdatRange` holds `u64` offsets and is built with
  `MdatRange::new` / read with `start`/`end`, and `sample_bytes_budget` takes
  and returns `u64`.
- `Error::SampleDataBudgetExceeded::limit` is `u64`, matching the offsets and
  byte counts it bounds.
- The box walkers are consolidated into one iterator. `BoxRef`, `ClampedBox`,
  `box_iter`, `clamped_boxes`, `find_top_box`, `find_child_box`, `child_boxes`,
  `walk_children`, `ChildBox`, `box_support::box_body`, `is_four_cc`,
  `child_extent`, `child_extent_in`, `encode_box_header` and
  `write_compact_box_header` are removed. Use `BoxItem`/`BoxIter` (with
  `BoxIter::new` or `BoxIter::clamped`), `BoxItem::children`, `find_box`,
  the single `box_types::box_body`, `BoxType::is`, `write_box_header` and
  `write_full_box_header`. Wire bytes and parsed results are unchanged.
- New crate. Nothing was released before this entry, so there is no previous
  path to break.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `MovieBox`, `TrackBox`, `Meta`, `Ilst`, `Udta`, `Gpmf`, `oma_drm::DiscreteHeadersBox` and `oma_drm::ContainerBox` implement `broadcast_core::ParseWith` over the caller's `Limits` (`GpmfLimits` for `Gpmf`) and no longer implement `Parse`; `Meta::parse_with_limits`, `Ilst::parse_with_limits` and `Udta::parse_with_limits` are the trait's `parse_with`. `Limits::for_slice`, `SLICE_PARSE_DEPTH` and `SLICE_PARSE_TRUN_SAMPLES_WITHOUT_FIELDS` are deleted: the library no longer derives a limit from the slice length or a constant. `MovieFragmentBox::parse_body`, `TrackFragmentBox::parse_body` and `TrackFragmentRunBox::parse_body` (which drew on a fixed zero-width budget) are deleted: use `parse_body_budgeted` with the caller's `Limits::max_zero_width_trun_samples`. `TrackInfo::from_trak`, `writer::fragmented::protect_media_segment` and `protect_media_segment_grouped` take a `&Limits`, and `coverage::TypedBox::proves` takes one. `smooth::fragment_track_id` reads the first `tfhd` without decoding the fragment's runs, so a malformed `trun` no longer fails it.
### Added
- `codes`: the sample-entry, codec-configuration and media-header four-CCs a muxer spells (`AVC1`, `HVC1`, `MP4A`, `ESDS`, `DAC3`, `NMHD`, ...), so no other crate writes a box four-CC literal (#4560).
- `Vp9ConfigurationBox::rfc6381_for(four_cc)` and `Vp8SampleEntry::rfc6381()`: the RFC 6381 string of a `vp08` entry (`vp08.PP.LL.DD`); `Vp9ConfigurationBox::rfc6381` is `rfc6381_for(*b"vp09")`.
- `OpusSpecificBox::from_opus_head` and `to_opus_head`: the one conversion between the `dOps` box (big-endian, `Version` 0) and the Ogg/Matroska `OpusHead` identification header (RFC 7845 §5.1, little-endian, signature, `Version` 1), and `DOPS_VERSION`.
- A hybrid movie (a `moov` with sample tables that hold samples, and movie fragments after it) is rewritten byte for byte through the same reader, plan and writers as a pure progressive or pure fragmented one: `Layout::with_fragments_following` lays the progressive part out so the boxes carried after the last `mdat` come after the fragments, and `Writer::fragments_after` continues it with the fragmented writer, placed at the end of the progressive part with the plan's shell and `mvex` defaults (#4293).
- `cenc::SampleEncryptionGroupEntry`: `kid()`, `per_sample_iv_size()` and `constant_iv()` are removed; the entry holds its `keys()` (`SeigKey`, one for a single-key entry), `single_key()` returns it, and `is_multi_key()` says which form it is. `writer::SampleAux` and `SampleProtection`-side users gain `multi_key`. `sample_table::{CursorState,TrackCursor}::new_with_aux` take `Option<AuxInput>` instead of the bare IV size, which carries a `senc` the file keeps in the `trak` (#4318).
- `emsg::EmsgBox::timescale` and `timing::SegmentIndexBox::timescale` are `Option<Timescale>` (`None` for 0, `raw_timescale()` for the wire value): the box layer carries a zero timescale and writes it back; the reader reports a zero-timescale `sidx` and plays on; the meaning check moves to the consumers (`timed-metadata`, `dash-runtime` keep their own refusal) (#4318).
- `frag_offsets::sample_ranges_in_run_located` and `DataLocation` are new; the older entry points keep their signatures (#4318).
- The multi-key `seig` entry (`SampleEncryptionGroupEntry::new_multi_key`, `SeigKey`) and the keyed `senc` entry of its samples (`cenc::MultiKeySampleInfo`, `KeyIv`, `KeyedSubSample`, carried on `SampleAux::multi_key`) are typed, read and written byte for byte; the layout is a de facto one recorded with its evidence in `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md` sections 4 and 5, proved on the suite's `video_cenc_mkey_*` and `video_cbcs_mkey_const_iv_subs` files (#4318).
- `seig` mapped through a compact sample-to-group box (`csgp`, §8.9.5) in `stbl` and `traf`, fragment-local index flag included; a `senc` that a track keeps as a child of its `trak` (the GPAC multi-key files) is read for its samples; a protected track whose `sinf` states no `tenc` is no longer read without protection information (#4318).
- A fragment addressing an `mdat` earlier than the one just before it resolves against the earlier payloads the reader remembers, within the caller's `Limits::max_mdat_ranges_per_fragment`; on a forward-only source the same fragment is reported as `fragment-data-behind-position` (#4318).
- Fragment samples of a data reference without the self-contained flag are yielded as external and are not checked against this file's `mdat`s; a data entry of a type the crate does not model is decided by its own flag and reported as `unknown-data-reference` (#4318).
- `MPEG` conformance baseline: `published/isobmff/FX-VY-9436R.3_qhd.mp4` is recorded as a known-invalid file (#4318).
- A fragment whose samples carry `seig` groups (`SampleAux::encryption_group`) is written with the `sgpd`/`sbgp` pair that states them, fragment-local, and a `senc`/`saiz` whose entries take each sample's own IV width (`writer::fragmented::protect_media_segment_grouped`, `FragmentKeyGroups`); an IV that disagrees with its group's `Per_Sample_IV_Size` is refused (#4318).
- `gpmf`: GoPro GPMF, the key-length-value telemetry stream of a `gpmd` sample and of `udta`'s `GPMF` atom, as a typed tree (`Gpmf`, `GpmfEntry`, `GpmfBody`, `GpmfKey` naming the keys GoPro publishes, `GpmfType`, `GpmfScalar`, `GpmfStructure`). Header fields and the filler after a payload are kept as read, a complex `?` entry resolves through its `TYPE` entry into typed rows, and what cannot be decoded (an unpublished type, a size that is not whole values, a payload past a limit, bytes after the last well-formed entry) is kept as an explicit opaque body or `Gpmf::trailing`. `Gpmf::parse_report(bytes, &GpmfLimits)` never fails and reports each fault as a `Damage`; `GpmfLimits` has no default. Byte-exact on every `gpmd` sample and `GPMF` atom of the three committed GoPro captures (#4202).
- `metadata::GoProAtom` and `UdtaChild::{Gpmf, GoPro}`: the `FIRM`, `LENS`, `CAME` and `MUID` settings atoms a GoPro camera copies into `udta`, and the `GPMF` atom. The camera's `SETT`, `HMMT`, `BCID`, `GUMI` and `AMBA` atoms have no published meaning and stay opaque (#4202).
- `MetadataItem::{Copyright, Gpmf, GoPro}`: a `cprt` declaration, a GoPro telemetry stream and a GoPro settings atom are items of the logical `Metadata` view instead of being left out of it (#4202).
- Registered ISO/IEC 23090-10 identifiers (names only): the `v3ct`/`v3va`/`v3vg`/`v3vo` track references, the `eply`/`swpc` entity groups (`EntityGroupType::{Eply, Swpc}`) and the `v3nt` brand.
- `operating_points`: the `OperatingPointsRecord` (ISO/IEC 14496-15:2017 9.6.2.2, syntax checked against the rendered page) as the `oinf` item property (`ItemProperty::Oinf`, read on MPEG's multilayer HEIC conformance files) and the `oinf` sample group entry (`SgpdEntry::Oinf`).
- The `icph` incomplete hint sample entry (ISO/IEC 14496-12:2026 13.6.2) as a `TransformSampleEntry` on the plain `SampleEntry` base.
- `HandlerType::{Clcp, Mpeg, Musi, Qd3d, Sbtl, Sprt, Strm, Tmcd, Twen}` (the QuickTime media types the QuickTime File Format defines) and `Brand::B3g2a` (3GPP2 C.S0050-B).
- `nalu_scalable`: the ISO/IEC 14496-15:2010 and MPEG FileFormatConformance SVC/MVC/MVCD boxes, typed: `svcC`/`mvcC` (`ScalableConfigurationBox`, checked against MPEG's own SVC and MVC conformance files), `svcP`/`mvcP`, `vwid`, `icam`, `ecam`, `seii`, `iroi`, `sdep`, `vipr`, `swtc`, `sstl`, `mstv`, `stmg`, `stti`, `tstb` and `3dpr`; `NaluEntryBox::Scalable` surfaces the sample-entry children. `mvdC` and `a3dC` stay untyped (their `MVDDecoderConfigurationRecord` is not defined in any held document).
- `Framed<T>` and `HeaderForm`: the header form a box was read with (32-bit `size`, `size = 1` + `largesize`, or `size = 0`) carried once, at the header level, beside any typed box that parses and serialises whole, so a box read with a 64-bit or to-the-end header is written back byte for byte; round-trip tests across six box families (#4466).
- `Writer::init_segment(tracks, movie_timescale)`: the fragmented initialization segment without a writer, so nothing is capped that is never buffered (#4377).
- `smooth::{FragmentState, fragment_state, fragment_track_id, fragment_tfxd}`: the Smooth fragment inspection `transmux::smooth_fragment` carried, walked through `BoxIter` so a `largesize` or to-end `moof` classifies like any other (#4418).
- `mp4esds::EsdsBox::for_stream` and `mp4esds::AUDIO_ES_ID`: the one builder of a single-stream `esds` (`ES_ID`, `objectTypeIndication`, `streamType`, declared bit rates, optional `DecoderSpecificInfo`, the MP4-storage `SLConfigDescriptor`) that the demuxers each spelled out by hand (#4422).
- `FragmentedWriter::{unindexed_fragments, indexed_fragments}`: the fragments the index no longer describes, and the records held (#4356).
- Four-CC constants `init_segment::{MDHD, HDLR, MVEX, TREX}` and
  `movie_fragment::MFHD`, so a consumer no longer redeclares them.
- `cenc::SampleEncryptionGroupEntry`, the `seig` sample group entry (ISO/IEC
  23001-7, not held: a de facto layout checked against MPEG's conformance files
  and recorded with its evidence in
  `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`;
  crypt/skip pattern, `isProtected`, per-sample IV size, KID, constant IV,
  trailing bytes carried), parsed and written back byte for byte; the
  multi-key form, not evidenced, is refused as unsupported. `SampleRef::encryption_group`
  names the entry whose key replaces the track's `tenc` for that sample, from
  the `sbgp`/`sgpd` of the `stbl` or `traf` (fragment-local indexes above
  0x10000, `default_group_description_index`, ISO/IEC 14496-12:2026 §8.9.4),
  and `TrackInfo::encryption_groups` lists a protected track's `stbl` entries
  (#4300).
- `sample_table::SampleLocation` and `SampleRef::location`: whether a sample's
  data is in this file or in the other file a `url `/`urn ` data reference
  without the self-contained flag names (ISO/IEC 14496-12:2026 §8.7.2).
  `Reader::data_entry(track, description_index)` returns that `dref` entry, so
  a caller can resolve the location, and `driver::DriverError::ExternalSample`
  is what every driver's `read_sample` returns for such a sample (#4301).
- 3GPP timed text (`timed_text`, 3GPP TS 26.245 §5.15 to §5.17): the `tx3g`
  entry (`TextSampleEntry`, routed as `SampleEntryVariant::TimedText`), its
  `ftab` font table and optional `disp`, the shared `StyleRecord`/`BoxRecord`/
  `FontRecord`, the `styl`, `hlit`, `hclr`, `krok`, `dlay`, `href`, `tbox`,
  `blnk`, `twrp` and `disp` sample modifier boxes, and `TextSample`, a typed
  view of one text sample (length, text, modifiers; an unknown or damaged
  modifier stays opaque). Checked against ffmpeg `mov_text` and GPAC TTXT
  imports.
- DIMS (`dims`, 3GPP TS 26.142 §7.2.5): the `dims` entry
  (`SampleEntryVariant::Dims`), `dimC` and `diST`. GPAC writes `dimC` without
  the FullBox version and flags the clause declares; both forms are read and
  written back as found (`SceneConfigForm`).
- 3GPP2 speech (`threegpp2`, 3GPP2 C.S0050-B §8.4.3 to §8.4.8): the `sevc`,
  `secb`, `secw`, `sqcp`, `ssmv` and `svmr` entries
  (`SampleEntryVariant::ThreeGpp2Speech`) with their `devc`, `decb`, `decw`,
  `dqcp`, `dsmv` and `dvmr` boxes, every reserved field carried as read (GPAC
  writes 1 where the tables print 2). The MP4RA `sample-entries` table counts
  `sevc`, `sqcp`, `ssmv` and `tx3g` as typed.
- More QuickTime and Apple boxes (#4258). The Apple TN2162
  uncompressed Y'CbCr entries `2vuy`, `yuv2`, `v308`, `v408`, `v216`, `v410` and
  `v210` read as `QuickTimeVideoEntry` with `uncompressed_ycbcr_format()`
  (`UncompressedYCbCrFormat`: depth, alignment, scheme) and typed extension
  accessors (`extensions()`, `colr()`, `fiel()`, `pasp()`, `clap()`, `gama()`,
  `sgbt()`, `chrm()` over `quicktime::video_ext`'s `GammaLevelBox`,
  `SignificantBitsBox` and `ChromaBox`); an entry missing an extension TN2162
  makes mandatory is reported as `Warning::UncompressedYCbCrExtensionMissing`
  in every mode, never refused. `ColourType::Nclc` and `NclcColourInfo` type the
  QuickTime `nclc` `colr` (the MP4RA colour-types table is now fully typed).
  The partial sync sample atom `stps` is `StblChild::Stps`
  (`PartialSyncSampleBox`, bytes past its table carried); the audio channel
  layout atom `chan` is `AudioChannelLayoutAtom`
  (`SampleEntryVariant::quicktime_channel_layout`); `WaveAtom::has_terminator`
  reports `wave`'s terminator; the `gmhd` `text` atom is
  `TextMediaInformationAtom` (`GmhdAtom::text_media_information`); the
  self-reference `alis` data entry is `DataEntry::Alias` (de facto, checked
  against Apple-authored movies; an alias-record `alis` stays opaque); and
  Apple's stereo video `vexu` with `must`, `eyes`, `stri` and `hero` (Stereo
  Video ISOBMFF Extensions 1.9.8) is `VideoExtendedUsageBox`, reached through
  `SampleEntryVariant::video_extended_usage` (MP4RA `vexu` now typed). `chpl`,
  `tapt`, `gmhd`/`gmin`/`tcmi` and `wave`/`frma` are pinned against real files.
  `yv12` and `I420` stay untyped: no published or de facto layout exists.
- The protection and streaming boxes GPAC reads that no MP4RA table registers
  (#4258), each a typed box with private fields, symmetric parse/serialize and
  every reserved bit and trailing byte carried: `piff` (PIFF 1.1 5.3: the
  `uuid` Protection System Specific Header, Sample Encryption with the override
  and sub-sample flags, and Track Encryption boxes, the `piff` brand and
  scheme), `smooth` (MS-SSTR 2.2.4.4-2.2.4.5: `TfxdBox` and `TfrfBox`, versions
  0 and 1, the one-byte `tfrf` count real files use), `adobe` (F4V 10.1
  2.8.8.8 and 2.11: `adkm`, `ahdr`, `aprm`, `aeib`, `akey`, `flxs`, `adaf`,
  `abst`, `asrt`, `afrt`, `afra`) and `isma` (ISMA E&A 1.1 9.2: `iKMS`,
  `iSFM`, `iSLT`). The readers reach them through
  `SchemeInformationBox::{piff_track_encryption, adobe_kms, isma_kms,
  isma_sample_format, isma_salt}`, `MovieBox::piff_protection_headers`,
  `TrackFragmentBox::{tfxd, tfrf, piff_sample_encryption}` and
  `Reader::{bootstrap_info, fragment_random_access}` (a top-level `abst` or
  `afra` that does not parse is reported and skipped). `registered::Brand::Piff`
  is typed. Seven Bento4, GPAC and ffmpeg files under `fixtures/mp4/{piff,
  smooth,adobe,isma}/` pin every box against `MP4Box -diso`.
- Codec bindings and metadata boxes from #4258: the Google Spherical Video V2
  boxes (`spherical`: `st3d`, `sv3d`, `svhd`, `proj`, `prhd`, `equi`, `cbmp`,
  `mshp`, the mesh payload carried coded), reached from any visual entry
  through `SampleEntryInfo::{stereoscopic_3d, spherical_video}`; the VP
  binding's `vp08` entry and `SmDm`/`CoLL` (`vp_codec`, also on
  `Vp9SampleEntry::{mastering_display, content_light_level}` and
  `SampleEntryInfo::{vp_mastering_display, vp_content_light_level}`); the de
  facto `FFV1` entry and its `glbl` RFC 9043 Configuration Record, CRC reported
  not refused (`ffv1`); IAMF `iamf`/`iacb` (`iamf`); DTS-UHD `dtsx`/`dtsy` and
  `udts` (`dts_uhd`); VC-1 `vc-1`/`dvc1` (`vc1`); Dolby TrueHD `mlpa`/`dmlp`
  with the 32-bit `format_info` real files carry (`truehd`); PCM
  `ipcm`/`fpcm`/`pcmC` (`pcm`); and the ISO/IEC 23001-18 event track `evte`,
  `silb`, `emib`, `emeb` and `EventMessageSample` (`event_track`). The entries
  route through new `SampleEntryVariant` variants over the generic
  `codec_entry` sample entries. The MP4RA `sample-entries` and
  `sample-entries-boxes` tables count 15 more codes as typed.
- The 41 CMAF brands of ISO/IEC 23000-19 (draft, CD of the 4th edition,
  2026-07-17; each cross-checked against the MP4 registry, `cmfc`/`cmf2` also
  against GPAC-written files) are typed `registered::Brand` values instead of
  `Brand::Other`: the structural brands `cmfc`/`cmf2`, the addressable-media-
  object brands `cmfs`/`cmfl`/`cmff`/`cmfr`, the AVC/HEVC/scalable HEVC/VVC/
  EVC/LCEVC video, AAC/AAC multichannel/MPEG-H/USAC audio and WebVTT/IMSC
  subtitle media-profile brands, and the `ccea` supplemental-data brand. The new
  `cmaf_brands` module gives each its role (`Brand::cmaf_kind`,
  `CmafBrandKind`) and reads a `ftyp`/`styp` brand set (`CmafBrands`) for its
  brand-level findings (`CmafBrandFinding`: an addressable-media-object brand
  in a `ftyp`, a structural major brand with a non-zero `minor_version`). The
  draft's new `cmf1` brand is in neither the registry nor a real file and is not
  typed. `init_segment::EDTS` names the Edit Box four-CC. The MP4RA `brands`
  table counts the 41 as typed, and `isoX` in the unlisted table is pinned
  not-applicable as a registry pattern for the per-edition `iso` brands.
- The ISO/IEC 14496-15 NAL-unit video boxes added after the base configurations
  (`nalu_config_ext`): the HEVC tile track's `hvtC` (2017 10.5.2.2), the
  layered-HEVC `lhvC` record (2017 9.4.3, sharing the HEVC record's NAL-array
  reader), the VVC `vvnC` (2022), the SVC/MVC/MVD scalability SEI boxes `seib`,
  `vsib`, `3sib`, and the SVC metadata entry's `qlif` and `svmC` (2010 D.3.2,
  with the overall statement). `NaluEntryBox` dispatches them and
  `NaluVideoSampleEntry::entry_boxes` parses them from an entry's children on
  demand; `vvs1` and `vvcN` route as NAL-unit video entries. Reserved bits and
  trailing bytes are carried as read.
- The `trif` tile region sample group entry is typed
  (`SgpdEntry::Trif(TileRegionGroupEntry)`, 2017 10.3.2), proved on a
  kvazaar + MP4Box HEVC tile file (`fixtures/mp4/nalu/hevc-tiles.mp4`).
- The 14496-15 grouping and reference identifiers: sample groups `tsas`, `trif`,
  `oinf`, `lbli` (2017) and the VVC `dcfi`, `minp`, `opth`, `pss1`, `rror`,
  `spid`, `spli`, `spor`, `sulm`, `vopi`; track groups `alte`, `cstg`, `snut`;
  track references `evcr`, `mixn`, `recr`, `subp`, `vref`, `vreg`, `vvcN`; entity
  groups `acgl`, `amgl`, `swtk`, `vvcb`. The 2022 codes come from the MPEG
  FileFormatConformance syntax of 14496-15:2022. 38 MP4RA codes move to typed.
- Fuzz target `isobmff_registered_families` round-trips every box of the
  DVB, OMA DRM, DECE, JP2 and uncompressed-video families byte for byte. Its
  first run found a `cpal` with no palette components claiming four billion
  entries, which allocated before refusing; such a box is now refused.
- The MP4RA V3C carriage codes (ISO/IEC 23090-10, held only as the second
  DIS) stay held, untyped: nothing machine-readable or written by a tool here
  can cross-check the draft. `v3mp` and `v3st`, which that draft does not
  name, are counted as not held.
- ISO/IEC 23001-17 uncompressed video and images are typed from the draft
  (DIS w22011 and its improvement text N00802), cross-checked field by field
  against GPAC 26.07 `uncvg` files (`uncv`): `cmpd`, `uncC`, `cpal`, `cpat`,
  `sbpm`, `cloc` and `fpac` as item properties (`ItemProperty::Uncompressed`)
  and `uncv` sample entry children (`SampleEntryVariant::Uncv`), and the
  `unci` item type. Where the DIS and the files disagree on a field width
  the files follow the improvement text's editor's notes, and that is the
  width read. `clev`, `splz`, `snuc`, `disi`, `ilcp`, `ilce`, `scvg` and
  `stvg` stay held, untyped (no file carries them to cross-check the draft);
  `taic`, `itai` and `stai` move to not held (they are in Amendment 1, which
  is not held).
- The JP2 file format (Rec. ITU-T T.800 (06/2019) Annex I) is typed (`jp2`):
  `Jp2File` reads a whole JP2 file into the signature `jP  `, the `ftyp`, the
  `jp2h` superbox (`ihdr`, `bpcc`, the JP2 `colr`, `pclr`, `cmap`, `cdef`,
  `res ` with `resc`/`resd`), `jp2c` and the `uinf` superbox with `ulst` and
  `url `; the `jp2 `, `J2P0` and `J2P1` brands map to typed `Brand` values.
  `jp2i` is pinned not-applicable (T.800 I.6 reserves its contents), and the
  JPEG 2000 in HEIF and Motion JPEG 2000 codes move to not held: T.800 names
  none of them, and neither ISO/IEC 15444-16 nor 15444-3 is held.
- The DECE Common File Format 2.2 boxes are typed (`dece`): the content
  information `coin`, the AVC NAL unit storage `avcn` (refused when its
  record would not write back to its own bytes), the trick play `trik`, the
  base location `bloc` and the asset information `ainf`; the `ccff` and
  `uvvu` brands map to typed `Brand` values. Unterminated strings, reserved
  bytes and trailing bytes are carried as read.
- The OMA DRM Content Format 2.0.1 boxes are typed (`oma_drm`): the common
  headers `ohdr` with its textual headers and the `grpi` group key, the
  Discrete Media container `odrm` with `odhe` and `odda` (their 64-bit header
  form kept), the `icnu`/`infu` user-data boxes (`UdtaChild::OmaUri`), the
  `mdri` mutable information with `odtt`/`odrb`, and a PDCF track's `odkm`
  with `odaf` (`SchemeInformationBox::oma_kms`); the `odcf` brand maps to
  `Brand::Odcf`. `odkm` keeps its children in wire order because Bento4 writes
  `odaf` before `ohdr`. Four fixtures under `fixtures/mp4/oma/` (GPAC and
  Bento4 PDCFs, a Bento4 DCF and a DCF carrying every optional box) are
  asserted against `mp4dump`/`MP4Box -diso`.
- The DVB File Format (ETSI TS 102 833 V1.2.1) is typed (`dvb_file`): the
  parallel-indexing `dstg`/`dsgd` boxes (`StblChild::Dstg`/`Dsgd`, read in
  `stbl`) over the index configuration, characteristics and inaccuracy
  structures (5.3.2), the `ixse`/`mlix` index sample entries
  (`SampleEntryVariant::DvbIndex`, 5.3.3.2), and the System Renewability
  Message boxes `srmc`/`srmb` (5.4.6). The `dvt1`/`dvr1` brands, the
  `dmbd`/`dtva`/`ipdc`/`uri `/`cpad`/`skmm` handlers and the `cpcm` scheme map
  to typed `registered` values. Every reserved bit, additional box and
  trailing byte is carried as read; all 15 DVB codes of the MP4RA tables are
  typed.
- The Apple Lossless sample entry is typed (`alac::AlacSampleEntry`, routed as
  `SampleEntryVariant::Alac`): the magic cookie's `ALACSpecificConfig` and
  optional `ALACChannelLayoutInfo` (`AlacSpecificConfig`,
  `AlacChannelLayoutInfo`, `AlacChannelLayoutTag`) in its `alac` full box
  (`AlacSpecificBox`), whether the box is a child of the entry (MP4/M4A) or sits
  inside a QuickTime `wave` atom (`AlacWave`). Every other child and any bytes
  no box covers are kept in wire order, so real files round-trip byte for
  byte; a cookie box that does not parse is carried opaque. The `alac` row of
  the MP4RA sample-entry table is now typed.
- The MP4 file format's remaining object-descriptor and handler surface
  (ISO/IEC 14496-14:2003): the MPEG-4 stream handler types (`odsm`, `sdsm`,
  `crsm`, `ipsm`, `m7sm`, `ocsm`, `mjsm`) and the `mp41`/`mp42` brands are typed
  values, and the `mp4s` and `m4ae` sample entries route through
  `SampleEntryVariant::{Mp4s, Mp4AudioEnhancement}` instead of staying opaque
  (they keep their `esds` child).
- `mp4esds::Mpeg4ExtensionDescriptorsBox` (`m4ds`, ISO/IEC 14496-15:2017
  §5.4.2.1): the extension descriptors an AVC sample entry may carry, each read
  through the `esds` descriptor vocabulary.
- `visual_ext::FieldHandlingBox` (`fiel`, QuickTime video sample description
  extension) with `FieldOrder`.
- The NAL-unit video sample entry list gains the HEVC family entries and the
  extraction entries (`hvc3`, `hev3`, `hvt2`, `hvt3`, `lhe1`) and the MPEG-5
  EVC entries (`evc1`, `evm1`, `evs1`, `evs2`), which share the one
  `VisualSampleEntry` type the crate already parses.
- The OMA DRM `odkm` restricted scheme type.
- `nalu_substream`: the scaled and multiview sub-stream information boxes of
  ISO/IEC 14496-15:2010 Annexes F and G — `ldep`, `buff`, `svdr`, `svip`,
  `svpr`, `rrgn`, `tiri`, `tibr`, `mvcg` and `mvra` — each with its reserved
  fields carried as read, and `mvcg` keeping an entry type the syntax does not
  define together with the rest of the box. The MP4RA table types the nine
  with a proven instance; `svpr`'s is pinned held-untyped until its own
  instance is proven.
- The MP4RA table types `buff` and `svpr` (their proof instances had the wrong
  length, so both stayed held-untyped). `iods` was typed but registered nowhere:
  `mp4esds::ObjectDescriptorBox` joins `TYPED_BOXES`, so a type the crate
  parses is a type the registry knows.
- The MIAF brands (ISO/IEC 23000-22:2019 10 and Annex A): `miaf`, the
  application brands `MiPr`, `MiAn`, `MiBu`, `MiAC`, `MiCm` and the profile
  brands `MiHB`, `MiHA`, `MiHE`, `MiAB` and the four later HEVC profile
  brands `MiHD`, `MiHR`, `MiHH`, `MiHX` map to `registered::Brand` values
  instead of `Brand::Other`. They stay out of `ImageBrand`, which is the HEIF
  clause 10 set; the four the registry has not listed yet are pinned as typed
  but not registered.
- The NAL-unit video sample entries the HEVC and EVC families register
  (`hvc3`, `hev3`, `hvt2`, `hvt3`, `lhe1`, `evc1`, `evm1`, `evs1`, `evs2`)
  parse as `NaluVideoSampleEntry`.
- `registered::RestrictedSchemeType::Vvvc` (`vvvc`).
- The reader takes a caller policy for what a report of skipped content means
  (`ReaderConfig::with_damage_policy`, `ItemReaderConfig::with_damage_policy`,
  `broadcast_core::damage::DamagePolicy`): the default publishes every report
  and continues, `Disposition::Fail` stops the read with the same `Damage`
  inside the new `Error::Damage`. `ReaderConfig::with_resync_scan_limit` bounds
  how far the walk may scan for the next top-level box header after one declares
  an impossible size (`None`, the default, scans to the end of the input).
- `Reader::set_total_len`: a range-reading caller learns the input's length
  from its first response, and a truncated input can only be reported as
  truncated once the reader knows how long it is.
- The seven MPEG-4 Media Header box types ISO/IEC 14496-14:2003 5.5.2 reserves
  and leaves unused (`odhd`, `crhd`, `sdhd`, `m7hd`, `ochd`, `iphd`, `mjhd`)
  are pinned not-applicable: the edition that names them defines no syntax for
  them.
- `CursorState::tolerant` (crate-internal) reads a track's sample tables as far
  as they go, reporting each table it had to do without and cutting the sample
  count to the shortest extent every table agrees on.
- The QuickTime `chan` atom types its whole body (#4258). `AudioChannelDescription`
  holds one 20-byte record (`ChannelLabel`, `ChannelFlags`, three `f32` coordinates, kept
  bit for bit); `ChannelLabel` (110 constants of the Core Audio label table),
  `ChannelLayoutTag` (208 constants, the channel count in its low 16 bits and the
  published channel order through `channel_order()`), and the bit sets
  `ChannelBitmap` (27) and `ChannelFlags` (4) carry every published constant, and an
  unlisted label or tag is `Reserved(u32)`; the tags completed by a channel count are `DiscreteInOrder(u16)`, `HoaAcnSn3d(u16)`, `HoaAcnN3d(u16)` and `Unknown(u16)`. A count that states more descriptions than
  the atom holds is kept (`declared_description_count()`, `descriptions_truncated()`)
  and reported as `Warning::ChannelLayoutTruncated`; trailing bytes are kept.
- **Both readers degrade a box they cannot reproduce instead of refusing the
  file.** `Reader` keeps a non-structural box (`edts`/`elst`, `trgr`, `elng`,
  a media header, `gmhd`, a `udta`/`meta` atom) opaque in its own position,
  byte-exact, and reports it as `Warning::UnrepresentableBox`; bytes a
  structural box carries past its declared fields are reported as
  `Warning::TrailingBytes`. The `Reader` docs table states the split. The item
  reader does the same for item properties, entity groups, item references and
  the derived/region/integrity item bodies, reporting
  `ImageFinding::UnrepresentableBox`, and reports carried bytes as
  `ImageFinding::TrailingBytes`. A second file-level `meta` box is carried and
  reported as `ImageFinding::ExtraMetaBox`. `ItemPropertyContainerBox` gains
  `parse_body_degrading`, `ItemPropertiesBox`, `ItemReferenceBox` and
  `GroupsListBox` gain `parse_degrading`, and `item::DegradedChild` names what
  was kept. Only structure a reader cannot walk (the sample tables, the item
  location and information tables, the property association) remains an
  error.
- **The MP4 registration tables are measured, and their held codes typed
  (issue #4167).** `coverage::mp4ra` pins every code in all 30 MP4RA tables as
  typed, held-but-untyped, not-held or not-applicable, and
  `tests/it/mp4ra.rs` proves the partition against the CSVs and the README
  counts. The registered identifier codes gain typed enums in `registered`
  (`Brand`, `HandlerType`, `SampleGroupType`, `TrackReferenceType`,
  `TrackGroupType`, `TrackSelectionType`, `KeyNamespace`,
  `RestrictedSchemeType`), each mapping a four-CC to a named variant and back,
  with accessors on `HandlerBox`, `TrackReferenceTypeBox`, `TrackGroupTypeBox`,
  `TrackSelectionBox`, `KeyEntry`, `SampleToGroupBox`,
  `SampleGroupDescriptionBox`, `SchemeTypeBox`, `FileTypeBox` and
  `SegmentTypeBox`. New typed boxes: `sthd` (`SubtitleMediaHeaderBox`, now
  reported by `MediaInformationBox::media_header` as
  `MediaInformationHeader::Subtitle`), `wide` (`WideAtom`), `tran`
  (`TranscodingInfoBox`/`AvcTranscodingInfo`) and the `c608` sample entry
  (`ClosedCaptionSampleEntry`, dispatched as
  `SampleEntryVariant::ClosedCaption`). `ItemType` gains `Auvd`, `Evc1`,
  `Hvt1`, `Lhv1`, `Jpeg`, `Sato` and `Vvc1`; `ItemProperty` gains `Stvi` and
  `VvcC`; `EntityGroupType` gains `Opeg`. 604 of the 1566 registered codes are
  typed; the README lists the remaining held and not-held counts per table and
  the specifications not held, in unlock order.
- **Every ISO/IEC 14496-12:2026 box type is typed.** The hint-track family
  joins the crate: `hnti`/`rtp `/`sdp `, the `hinf` counters, the sample-entry
  children `tims`/`tsro`/`snro`/`tssy`/`rssr`/`srpp`/`rtpx`/`rcsr`, the MPEG-2
  TS entry metadata `tPAT`/`tPMT`/`tsti`/`istm`, the RTP and MPEG-2 TS hint
  sample entries, and the RTP sample format. The FLUTE file-delivery family
  follows: `fiin`/`paen`/`fpar`/`fecr`/`fire`/`segr`/`gitn`, the FD hint sample
  entry, `fdsa`/`fdpa`/`extr`/`feci`, the FD sample format, and the `fdel` item
  information extension. `btrt`, `stsh` and `rsot` complete the set;
  `SampleEntryInfo` gains `hint` and `bit_rate`, `TrackInfo` gains
  `hint_information` and `hint_statistics`, and `Metadata` gains
  `fd_item_information`. The coverage test now reports 167 of 167 registry box
  types.
- **Gain map metadata typed (Amd 1 6.6.2.4.2).** `image` gains
  `GainMapMetadata` with its `GainMapChannel`, `SignedRational` and
  `UnsignedRational` values and the `GainMapField` names, read and written
  byte-exactly. The layout is the one libavif, CrabbyAvif, Skia and libultrahdr
  agree on; a body with a `minimum_version` above 0, a reserved flag bit set or
  trailing bytes stays the opaque payload it was and round-trips.
  `ToneMapImage::with_metadata` builds a `tmap` body from the typed value, and
  a zero denominator is reported as `ImageFinding::GainMapZeroDenominator`
  rather than refusing the read. Three real fixtures written by
  `avifgainmaputil` 1.4.2 (multichannel, single-channel and swapped base)
  cover it.
- **Image-sequence and region sample group entries typed (Amd 1).** `sgpd`
  now dispatches `eqiv`, the five bracketing entries (`aebr`, `wbbr`, `fobr`,
  `afbr`, `dobr`), `pano`, and the `refs`, `regm` and `udes` entries to typed
  `SgpdEntry` variants that read and write byte-exactly; the `rgan`
  region-track sample entry joins the movie reader's typed sample-entry
  dispatch as `SampleEntryVariant::Rgan`.
- **Still images brought to the current HEIF edition (issue #4167).** The item
  layer now reads and writes ISO/IEC 23008-12:2025 (third edition) with
  Amendment 1 applied, not only the 2017 subset. New modules `image_props`
  (every clause 6.5 property added since 2017: `iscl`, `rref`, `crtt`, `mdft`,
  `udes`, `altt`, the capture-information set `aebr`/`wbbr`/`fobr`/`afbr`/
  `dobr`/`pano`, `tols`, `wipe`/`zoom`/`fade`/`splt`, `stpe`, `ssld`, `prdi`,
  `sstr`, `cmex`, `cmin`, and Amendment 1's `cexg`, `dadj`, `stag`, `reve`,
  `ndwt` and the `mskC` mask configuration), `image_derived` (`tmap` tone-map
  derivation with its ISO 21496-1 metadata typed, and `cfen` colour format
  enhancement), `image_groups` (typed `pymd` tile data and `rgpa` areas),
  `image_brands` (clause 10 typed brands, reader-property union and
  structurally checkable findings), `image_sequence` (`ccst`, `auxi`, the
  `refs` sample group), `region` (`RegionGeometry` for every geometry at both
  field widths, `RegionItem`, region-track configuration/sample, the `regm`
  and `udes` sample groups) and `integrity` (`md5i` and the `mint` item body).
  `ItemProperty` gains all of them plus the reused `subs`; `DerivedImage` gains
  `ToneMap`/`ColourFormatEnhancement`; `ItemType` gains `Tmap`, `Cfen`, `Mski`
  and `Rgan`; `ReferenceType` gains `pred`, `prem`, `dpnd`, `mask`, `eroi`,
  `drgn`, `rpds` and `anot`; `EntityGroupType` gains the clause 6.8 set and
  `ImageGroupBody` types the `pymd`/`rgpa` bodies. `StillImage` reports typed
  brand and structure findings and exposes a tone map's base/gain-map pair and
  metadata, a stereo pair, a group's entities, an image's region items and an
  item's capture information; `Item` carries typed region and integrity bodies;
  `ItemWriter` can add derived, region and integrity items whole;
  `TrackInfo::is_image_sequence`, `coding_constraints` and
  `auxiliary_type_info` surface clause 7. The per-clause coverage table, the
  2017-vs-2025 re-check and the OPEN list live in the private repo at
  `private/specs-verified/mpeg/heif/isobmff-coverage-2025.md`.
- Four new still-image fixtures (`heif/props.heic`, `heif/tiled.heic`,
  `heif/premult.heic`, `heif/groups.mp4`) written by `heif-enc`/`MP4Box` and a
  twelfth example, `heif_2025`.
- **Tier 3 and tier 4 box types: metadata tracks, file-level extras, schemes
  and the newer audio and colour signalling (issue #4167).** New modules
  `meta_track` (ISO/IEC 14496-12:2026 §12.3.3, §12.5.3, §12.8.4, §8.10.2,
  §8.11.2: `uri `/`uriI`/`txtC`/`mime`, `xml `/`bxml`, `cprt`, the metadata key
  table's `keyd`/`loca`/`setu`, and the `metx`/`mett`/`stxt`/`urim`/`mebx`
  sample entries), `scheme` (§13.4.8, §13.5.3, §13.5.5, §13.5.6.2, §13.6.3:
  `rinf`, `csch`, `spki`, `scrb`, `cinf`) and `audio_elements` (§12.2.8–14:
  `ardi` with its `AudioRenderingIndication` label enum, `aelm`, `aedb`,
  `aepp`, `aepr`, `aesb`, `aesd`). `segments` gains `imda`, `tyco`, `etyp` and
  `otyp`, `init_segment` gains `nmhd`, `hmhd`, `vvhd` and `mehd`, `track_desc`
  gains `strk`/`stri`/`strd`, `visual_ext` gains `amve`/`cclv`, `index_boxes`
  gains `assp` (typed inside `trep`), and `scrb`, `amve` and `cclv` are typed
  inside an `ipco`. The reader reports a metadata entry's URI and init data
  (`SampleEntryInfo::timed_metadata`), a track's media header
  (`TrackInfo::media_header`), its sub-tracks (`TrackInfo::subtracks`) and its
  restricted/scrambled/incomplete scheme boxes, and the file's extended types,
  original file type, identified media data and `mehd` duration. A sample
  addressed through an `imdt` data reference is resolved against the `imda`
  payload it names. Update: this takes the crate's coverage from 88 to 122 of
  the 167 ISO/IEC 14496-12:2026 registry box types.
- **The item layer: HEIF and AVIF still images read and written (issue #4167
  tier 2).** New modules `item` (ISO/IEC 14496-12:2026 §8.11/§8.15: `iloc`,
  `iinf`/`infe`, `pitm`, `iref` with its typed reference boxes,
  `iprp`/`ipco`/`ipma`, `idat`, `ipro`, `grpl`/`EntityToGroupBox`, `brnd`,
  `hdlp`), `image` (ISO/IEC 23008-12:2017 clause 6 with its 2020 corrigendum:
  `ispe`, `pixi`, `rloc`, `auxC`, `irot`, `lsel`, `imir`, the `grid`/`iovl`/
  `iden` derived bodies, the HEVC/AVC configuration properties, and AVIF
  v1.2.0's `a1op`/`a1lx` and brands), `item_reader` (a sans-IO reader yielding
  brands, the primary item, every item with its properties, references and
  resolved data ranges, entity groups, image size/rotation/mirroring,
  thumbnails, auxiliary images, grid tiles/canvas, overlay layers, Exif/XMP
  ranges, and a byte-exact re-emit plan) and `item_writer` (builds a file from
  typed parts, choosing the `iloc` widths and offsets). A property whose
  syntax another clause already defines reuses that type; coded item data is
  opaque and addressed by byte ranges. New typed registry boxes take the
  crate's coverage to 88 of 167 ISO/IEC 14496-12:2026 types. New types
  `ItemId`, `PropertyIndex`, `GroupId`, `ItemType`, `ReferenceType`,
  `EntityGroupType`, `ItemStep`, `StillImage`, `ReemitOp` and `ItemWriter`.
  `Limits` gains caller-set item/property/reference count caps that default to
  unlimited.
- **Tier 1 box types and a tested coverage table (issue #4167).** New typed,
  private-field boxes with builders, accessors and symmetric parse/serialize:
  audio signalling `chnl`/`dmix`/`ludt` (`tlou`, `alou`)/`labl`; track
  description `elng`/`kind`/`trgr` (`msrc`, `ster`)/`tsel`/`stvi`; indexing
  `ssix`/`leva`/`pdin`/`trep`; sample tables `csgp`/`stdp`/`padb`/`stsg`.
  `elng`, `trgr`, `leva` and `trep` are typed in their containers, `kind`,
  `labl`, `ludt` and `tsel` in a track's `udta`, `stvi` in `schi`, and
  `csgp`/`stdp`/`padb` in `stbl`. `TrackInfo` now exposes the extended
  language, track groups, kinds, labels, loudness and track selection;
  `SampleEntryInfo` exposes an audio entry's `chnl`/`dmix`; `FragmentInfo`
  exposes the `ssix` and `leva` beside the `sidx`. `TrackBox::sample_group_mappings`
  reads both `sbgp` and `csgp` through the one `SampleGroupMapping` lookup.
  `coverage::TYPED_BOXES` is the crate's typed registry set (76 of 167
  ISO/IEC 14496-12:2026 box types), each row proving itself against a minimal
  box, and `tests/it/coverage.rs` pins every remaining type under its issue
  tier so the README count cannot drift.
- `sample_table::CursorState::new_with_aux` and `TrackCursor::new_with_aux`
  surface a progressive track's `stbl`-level `senc` on every `SampleRef::aux`,
  one entry per declared sample, so a protected progressive file reads exactly
  like a fragmented one. `cenc::SampleEncryptionBox::parse_box` parses a whole
  `senc` box, `cenc::clear_sample_entry` reconstructs the cleartext
  `frma`-format sample entry from an `encv`/`enca` entry, and
  `init_segment::sample_entry_variant` is public so a demuxer can reparse that
  cleartext entry.
- `writer::ProgressiveWriter::plan` exposes the `OwnedPlan` a progressive
  writer was built over, so a muxer feeding it can name a size/index mismatch
  with the plan's own values instead of the writer's box-level error.
- `frag_layout`: each movie fragment's write-back layout. `reader::FragmentInfo`
  now carries the `FragmentLayout` the reader recorded for it (which `tfhd`
  optional fields are present and their values, `default-base-is-moof`, the
  `trun` field choices, versions and split points, the `tfdt` version, the
  `traf`/`moof` child order including opaque boxes, and the top-level boxes
  between fragments), and `Reader::fragment_index` the forms of the `sidx`
  before the fragments and the `mfra` after them.
- `writer::FragmentedWriter::set_fragment_layout` writes a fragment exactly as
  a recorded layout states it, recomputing `tfhd.base_data_offset` and every
  `trun.data_offset` from where the fragment is placed and refusing a
  `tfhd`/`trun` default the samples contradict with
  `Error::LayoutMismatch`. `set_position` states where the emitted bytes land.
  Without a layout the output is unchanged.
- `set_compact_layout` writes the compact form
  `FragmentLayout::compact` derives: `tfhd` sample defaults where a track's
  samples agree and `first_sample_flags` where only the first differs.
- `with_sidx`/`with_mfra` emit a segment index and a trailing random-access
  index regenerated from the offsets the writer placed its own fragments at
  (`segment_index`, `trailer`), in the form a source recorded. Neither index is
  ever copied: carried offsets would be stale.
- `SampleEntryInfo::error` carries the sample-entry parser's own message when a
  known four-CC's `stsd` body fails to parse; `typed` is recovered by
  re-parsing the raw entry, so a demuxer can report the real cause (issue #952).
- `registry`: `BoxRegistry` registers a private box or sample entry from outside
  the crate. `BoxDef` names its four-CC (or `uuid` extended type) and an
  optional parent scope; `register` refuses a key this crate already types, or
  one already registered, unless `register_override` is used. A matching `stsd`
  entry comes back typed in `SampleEntryInfo::registered`,
  `BoxRegistry::parse_children` types the children of an opaque box, and
  `SampleEntry::from_registered` gives the writer the entry bytes it carries.
  `ReaderConfig::with_registry` attaches one; an unregistered box stays an
  `OpaqueBox` and writes back unchanged.
- A whole-file byte-identical round trip: a plan read from a file now carries
  the parsed `trak` shells, the `moov`'s extra children (`udta`/`meta`,
  `iods`, `mvex`), each `stbl` child a plan does not rebuild (`sgpd`/`sbgp`/
  `sdtp`) in its wire position, and the top-level boxes outside
  `ftyp`/`moov`/`mdat` (`free`, `wide`, `uuid`, `skip`) with their positions.
  `MovieShell`, `TopLevelBox` and `BoxPosition` are the plan-side types;
  `TrackSetup::shell` carries the per-track half, `FragmentedWriter::
  set_movie_shell`/`trailer` the fragmented one. A `PlanBuilder` plan carries
  none and writes exactly the previous layout, so every golden is unchanged.
- `HandlerBox::pre_defined` and `HandlerBox::reserved` are parsed and written
  back: a QuickTime file keeps its component type (`mhlr`/`dhlr`) and
  manufacturer code there, so a `.mov` round-trips byte for byte.
- QuickTime atoms are written as well as read: `SoundEntry`, `WaveAtom`,
  `GmhdAtom`/`GminAtom`/`TcmiAtom`, `TimecodeEntry` and
  `TrackApertureModeDimensionsBox`/`ApertureDimensions` implement `Serialize`
  as the exact inverse of their parse, including the `tmcd` wrapper, child
  order, the sample-entry reserved bytes and the `tcmi` reserved field.
  `MediaInformationBox` carries a typed `gmhd`, `TrackSetup` gains `gmhd` and
  `references` (`tref`), and `FileType::quicktime`/`without_ftyp` select a
  QuickTime-brand file or no `ftyp` at all.
- `VisualSampleEntryFields` keeps the SampleEntry `reserved[6]`, the
  QuickTime `revision_level`/`vendor`/quality block and any trailing pad, and
  `AVCSampleEntry`/`HEVCSampleEntry`/`VVCSampleEntry` keep the position of
  their config box among the extra boxes, so a typed `.mov` track serialises
  back to the file's bytes.
- `quicktime`, QuickTime atoms a camera or editing `.mov` carries:
- `Reader::end_of_unit(unit_end)` for sequential input: it declares that the
  bytes supplied so far end one self-contained unit (a media segment). A
  top-level box whose declared end runs past the unit is dropped; in permissive
  mode the cut fragment's samples wholly inside the unit stay available and a
  `Warning::TruncatedFragment` follows them, while strict mode returns the
  truncation error. The `moov`, its track state, the `trex` defaults and the
  running decode time are kept, and the top-level walk resumes at `unit_end`,
  so a damaged segment cannot affect the next one.
- `quicktime`, read-only QuickTime atoms a camera or editing `.mov` carries:
  sound description versions 1 and 2 (including the 64-bit version 2 sample
  rate and the four version 1 fields), the `wave` decompression container and
  its `esds`, the base media information header `gmhd`/`gmin`/`tcmi`, the
  `tmcd` timecode sample entry with `timecode_from_sample`, track aperture
  dimensions (`tapt`), chapter-title samples, and a `qt  ` or absent `ftyp`.
  `Mp4aSampleEntry::wave`/`esds` reach an `esds` inside `wave` through the same
  accessor as a top-level one, `TrackInfo` carries `tapt`, `MediaInformationBox`
  exposes `gmhd`, and `Reader::brand` reports the `ftyp` box. (They are read
  and written; see the first `[Unreleased]` entry for the serialisers.)
- `Mode::Permissive` and `Step::Warning(Warning)`: the reader tolerates the
  faults streaming-first design §4.7 lists (a clamped `moov` child, an
  unparseable known sample entry, an `mp4a` `wave` with no `esds`, a zero
  `mvhd` timescale, a truncated final `mdat` or fragment, a malformed middle
  `moof`) and reports each as a typed warning. Strict mode keeps rejecting
  them, and both modes still fail every `Limits` violation.
- `DriverStep::Warning` from every driver, `Advance::Warning` in the shared
  step classifier, and `broadcast-client`'s HTTP-range driver passes it too.
- `reader::TrackInfo::from_trak(&TrackBox)`: the reader's per-track view built
  from an already-parsed `trak`, for a caller that holds the whole `moov`.
  `Reader::movie_timescale()` and `Reader::is_fragmented()` expose the movie
  facts a demuxer needs without re-parsing it, and `Warning::position()`
  returns the absolute offset a tolerated fault starts at.
- `driver` (feature `std`): `FileReader<R: Read + Seek>` and
  `ForwardReader<R: Read>` answer the sans-IO `Reader`'s structure demands
  themselves and yield `DriverStep::{Tracks, Fragment, Sample, Done}`.
  `read_sample` fetches one sample's bytes under `Limits::max_sample_bytes`;
  the forward-only form retains one header's tail so a `largesize`/`uuid`
  re-read needs no backward seek, and reports a sample behind its position as
  `DriverError::SampleBehindPosition`. `Error::MoovAfterMdatForwardOnly` is
  unchanged and reaches `DriverError::Format`.
- `examples/list_samples`: print every track of an MP4 and its sample count
  through `FileReader`.
- `metadata`, typed MP4 metadata in both directions: `udta` user-data text
  (QuickTime international text and the 3GPP null-terminated form), `©xyz` as
  an `Iso6709` with `latitude()`/`longitude()`/`altitude()`, the 3GPP `loci`
  box, Nero `chpl` chapter lists, and `meta` with `hdlr`, `keys`, `ilst`
  (both the iTunes four-character items and Apple's `mdta` keyed items),
  `data`/`mean`/`name` and `----` freeform items. Every unknown atom, data
  type, `free` pad and item order round-trips byte for byte as an
  `OpaqueBox`. `Metadata`/`MetadataItem` is the logical view and
  `Metadata::to_udta`/`to_meta` write it back; `MovieMetadata` carries the
  movie's and each track's items.
- `MovieBox::metadata`/`TrackBox::metadata` parse the preserved `udta`/`meta`
  children under the caller's `Limits` without changing the typed tree, so
  every existing init-segment golden stays byte-identical.
- `Step::Metadata(&MovieMetadata)` from `reader::Reader`, emitted once after
  `Step::Tracks` when the movie or a track carries `udta` or `meta`.
- `DriverStep::Metadata(&MovieMetadata)` from every driver: `FileReader` and
  `ForwardReader` (and, above this crate, `isobmff-tokio`'s async driver and
  `broadcast-client`'s range driver) store the owned value and return a borrow,
  so a driver user sees the tags instead of the step being swallowed.
  `read_tags` and `write_tags` now drive the file through `FileReader`.
- `metadata::ItemKey`'s named keys: `TITLE`, `ARTIST`, `ALBUM`, `DATE`,
  `GENRE`, `COMMENT`, `ENCODER`, `COMPOSER`, `TRACK_NUMBER`, `DISC_NUMBER`,
  `COVER_ART`, and the Apple keyed names `APPLE_MAKE`, `APPLE_MODEL`,
  `APPLE_SOFTWARE`, `APPLE_CREATION_DATE`, `APPLE_LOCATION_ISO6709` (the keyed
  ones are `&'static str`, since a keyed `ItemKey` owns its `String`).
  `ItemKey` prints as text: `Display`/`Debug` write `©nam` for the atom and the
  reverse-DNS string for a keyed item, so a tag is never spelled as byte values.
- `Metadata`'s readers: `get`, `title`, `artist`, `album`, `date`, `genre`,
  `comment`, `encoder`, `track`, `disc`, `cover_art` (a `CoverArt` carrying the
  `data` type), `location` (a `©xyz` item or the keyed
  `com.apple.quicktime.location.ISO6709` text), and `chapters`. The setters
  `set_text`, `set_track`, `set_disc` and `remove` replace or append one item
  and leave every other item and the item order untouched.
- `read_tags` and `write_tags` examples.
- `writer::Writer::progressive`, the sans-IO progressive (single-file) writer:
  it fixes the whole layout from an `OwnedPlan` before a sample byte arrives
  (interleaved chunks, `stco` or `co64`, the `mdat` header form and every
  sample's absolute offset), then takes each sample with `push` and emits
  `Write { offset, bytes }` values. A `Sink::Seekable` caller places them in
  any order and the writer holds no sample bytes; a `Sink::AppendOnly` caller
  gets file order enforced, with out-of-turn samples held in a buffer capped by
  its own `reorder_bytes` (`Error::ReorderBufferFull`). A pushed length that
  disagrees with the plan is `Error::PlanMismatch`, a missing one at `finish`
  is `Error::PlanIncomplete`, and `Interleave::AsPlanned` without a source
  chunk table is `Error::NoPlan`.
- `plan::OwnedPlan` and `plan::PlanBuilder`: a progressive file's sample tables
  in their compact wire form (no per-sample expansion), with the `stsd`
  entries, `elst` entries, durations and source chunk layout, plus a builder
  that run-length codes each table as samples are pushed.
  `SamplePlan::to_owned_plan` turns a reader's index into one.
- `sample_table::build_stsc_with_descriptions`, the `stsc` builder that keeps
  one `stsd` entry per chunk (a plan read from a file writes back the runs it
  was read with); `build_stsc` is the same builder with the first entry
  everywhere.
- `writer::TrackSetup::language` (`mdhd.language`), so a track read from a file
  keeps its language when it is written back; a handler with no media header of
  its own (`meta`, `text`, `tmcd`, …) now gets `nmhd` unless the caller named
  another.
- The `reader` walks fragmented files: after a `moov` with `mvex` it reads one
  `moof` at a time under `Limits::max_fragment_bytes`, applies the `trex`
  defaults, learns the following `mdat` payload ranges from their headers
  (never their bytes), and emits `Step::Fragment` followed by one
  `Step::Sample` per sample with its `tfdt`-based decode time, effective sync
  flag, `tfhd`/`trex` description index and, for a protected track, the
  `senc` IV and subsample map in `SampleRef::aux`. A fragment's samples are
  addressed by `frag_offsets` from the `moof` and those ranges, so no byte
  inside an `mdat` payload is requested.
- `Reader::seek_to` on a fragmented file: the last sync sample at or before the
  time is found through a `sidx` seen before the fragments or, failing that,
  the trailing `mfra` reached through its `mfro` (which needs `total_len` and a
  seekable source); a file with neither is `Error::NoIndex`. The next material
  step after a seek is the `Step::Fragment` containing the time.
- Typed `tfra` (`TrackFragmentRandomAccessBox`), `mfra`
  (`MovieFragmentRandomAccessBox`) and `mfro`
  (`MovieFragmentRandomAccessOffsetBox`) in `timing`, both `Parse` and
  `Serialize`, with the entry count bounded by the box body.
- `cenc::sinf_of_sample_entry`, the one place that knows where a protected
  `encv`/`enca` sample entry's children (and so its `sinf`) begin.
- `movie_fragment::apply_trex_defaults`, the `trex` fallback for a fragment's
  sample defaults, moved down from `transmux`.
- `writer`, the sans-IO fragmented MP4 writer: `Writer::fragmented` returns a
  `FragmentedWriter` whose `init()` assembles `ftyp`+`moov` from `TrackSetup`
  values (a typed `SampleEntry` or a raw sample-entry box, so a track this
  crate has no codec for still writes), and whose `push`/`flush` emit one
  `[styp] [emsg]* moof mdat` fragment capped by `Limits::max_fragment_bytes`
  (`Error::FragmentTooLarge`). `writer::fragmented_segment` is the same
  builder for a caller that already holds its samples, and
  `writer::fragmented::protect_media_segment` (with `FragmentProtection`) is
  the CENC media-segment pass moved down from `transmux` — the
  `senc`/`saiz`/`saio` boxes are emitted by the writer when a sample carries
  `SampleAux`.
- `reader::Reader`, the sans-IO progressive-file reader: it asks the caller
  for structure byte ranges with `Step::Need`, surfaces every track
  (`Step::Tracks`, including handlers and sample entries transmux cannot map,
  with each `stsd` entry's raw bytes), then yields one `SampleRef` at a time in
  decode-time or file order, and `seek_to` lands every track on its sync sample
  at or before a time. It owns the supplied `moov` and nothing else, so a
  `moov` after a multi-gigabyte `mdat` costs headers only; a forward-only
  source gets a typed `Error::MoovAfterMdatForwardOnly` instead.
- `plan::SamplePlan`, the read plan `Reader::plan()` returns from the parsed
  index, with a per-track `cursor(&Limits)` and no per-sample storage.
- `sample_table::CursorState`, the walk's owning state (plain integers) that
  `TrackCursor` is now expressed over, so a reader that owns its `moov` bytes
  can keep a position per track without a self-referential borrow.
- `Error::{MoovAfterMdatForwardOnly, SupplyMismatch, NoIndex}`, and
  `Reader::bytes_requested()` under `scan-counters`.
- `Limits`, the hostile-input caps for the Phase 2 reader: walk depth, `moov`
  size, samples per track, one sample, one fragment and one metadata item,
  each with a named default and a `with_*` builder.
- Typed `stz2` (`CompactSampleSizeBox`, 4/8/16-bit entries) and `sdtp`
  (`SampleDependencyTypeBox`, four 2-bit fields per sample) as `StblChild`
  variants, both symmetric `Parse`/`Serialize`.
- `sample_table::TrackCursor`, a lazy per-track cursor over
  `stts`/`ctts`/`stsc`/`stsz`/`stz2`/`stco`/`co64`/`stss` yielding one
  `SampleRef` at a time with `len()`, `peek_decode_time()` and
  `seek_sync()`. It validates the tables against `Limits` up front and
  allocates nothing proportional to a declared sample count.
- `sample_table::{build_stts, build_ctts, build_stss, build_stsc}`, the
  run-length sample-table encoders moved down from `transmux`.
- Four-CC constants for the boxes the crate already modelled but had not
  named: `segments::{FREE, SKIP}`, `init_segment::{MOOV, MVHD, TRAK, TKHD,
  MDIA, MINF, STBL, STSD}`, `movie_fragment::{TRAF, TFHD, TFDT, TRUN}`,
  `cenc::{TENC, SENC, SAIZ, SAIO, SINF}`, `sample_groups::PRFT`, and
  `box_types::UUID` — so a consumer names a box type through `isobmff` instead
  of a raw literal (enforced by the `one_box_home` guard).
- `BoxItem` (one box: header, offset, whole bytes and body), `BoxIter::clamped`
  (the tolerant mode of the one walker), `BoxItem::children`, and the
  one-level `box_types::find_box` lookup. Strict iteration is `BoxIter::new`;
  the strict `parse_box` remains the single-box entry point.
- The ISO/IEC 14496-12:2026 box layer, extracted from `transmux`: the box /
  FullBox headers (64-bit `largesize`, `uuid` usertype), the `BoxIter`
  walker, `ftyp`/`styp`/`mdat`, the sample-table and timing boxes, the
  visual-extension boxes, the sample-group boxes, the movie-fragment boxes,
  the CENC boxes (ISO/IEC 23001-7 §12), and the §8.8.7/§8.8.8 fragment
  sample-offset resolver.
- `Error`, `Result` and the box-level `TrackId` (the 14496-12 `track_ID`,
  which prints as a bare integer and serialises transparently).
- `ser_timescale` (feature `serde`): serialise a `Timescale` as the plain
  ticks-per-second integer the wire box carries.
- The codec configuration boxes moved from `transmux`: `avcC`/`hvcC`/`vvcC`
  (`avc_config`/`hevc_config`/`vvc_config`), the AVC/HEVC NAL-unit newtypes
  (`nalu_types`), `av1C`/`vpcC` (`av1`/`vp9`), `dOps`, `dfLa`, `dac4`,
  `dac3`/`dec3`, `ddts`, `mhaC`, the Dolby Vision record (`dovi`), the
  `mdcv`/`clli` bodies (`hdr_boxes`), the `esds` descriptor chain
  (`mp4esds`), and the AVS2/AVS3 configuration records
  (`avs2`/`avs3`/`avs3_audio`), with the real-fixture tests that exercise
  them.
- The sample entries and the `moov` tree moved from `transmux`:
  `init_segment` (`mvhd`, `tkhd`, `mdhd`, `hdlr`, `vmhd`/`smhd`, `dref`,
  the sample-table boxes, `stsd`, the audio/visual/subtitle sample entries,
  `SampleEntryVariant`, `StblChild`, `TrackBox`, `MovieBox`, `mvex`/`trex`,
  `edts`, the AVC parameter set stream and the box-level
  `protect_sample_entry`), `sample_entries`, `subtitle_entries`,
  `avc_parameter_set`, `track_reference`, and the `av01`/`vp09`/`avs3`/`avst`
  sample entries in `av1`/`vp9`/`avs3`, with their in-file and real-fixture
  tests.
- `sample_entries::SAMPLE_ENTRY_RESERVED_LEN` and
  `init_segment::MediaInformationBox::set_leading_opaque_header` are public:
  a caller above this crate builds an audio sample entry and installs an
  opaque media header.
- `emsg` (ISO/IEC 23009-1 §5.10.3.3, DASH-IF IOP Part 10): `EmsgBox`,
  `PresentationTime`, `EmsgVersion` and the box constants, moved from the
  absorbed `mp4-emsg` crate, plus its real-fixture tests and examples. The
  emsg parse/serialize errors are variants of this crate's `Error`.

### Changed

- Re-grounded draft-sourced citations on the published editions (#4548): `m4ae` cites ISO/IEC 14496-14:2020 clause 6.7 (the 2003 number 5.6 was stale); the `stpp`/`wvtt` entries cite ISO/IEC 14496-30:2018 clauses 5.5/6.5/6.6 (TTML is clause 5, WebVTT clause 6) instead of working-draft numbers; the CMAF, uncompressed-video, MIAF, V3C and MPEG-H `mhaC` documentation now says which edition is published and that only its publisher preview is held; the 14496-15 conformance syntax is cited at `third_party/mpeg-ff-conformance`. No behaviour change.
- Documented the slice-parse policy on `Limits::for_slice`: `Parse::parse(&[u8])` derives every byte and entry cap from the slice it was handed, and only the recursion depth and the zero-width `trun` allowance are constants (#4489).
- Every box body reader reads through one `broadcast_core::wire::Reader` cursor instead of the `take`/`read_u8`/`read_u16`/`read_u32`/`read_u48` helpers over a shared `usize`; the box-internal string and record readers (`take_c_string`, the `*String::read` and `*Record::read` family) take the `Reader`. Behaviour and bytes are unchanged (#4489).
- The reader and the item reader read their wire fields through the checked `broadcast_core::wire::Reader` instead of the panicking `*_at` readers (#4489).
- The progressive writer tracks which samples were pushed in one bit each, not one byte (#4360).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers and its local 24-bit, 16/32/64-bit reader and writer copies (`dvb_file`, `mp4esds`, `nalu_substream`, `emsg`, `box_support::put_u24`, `alac`'s `put`) are gone; accepted input and error values are
  unchanged (owner decision Q5).
- The `BitError` mapping and the checked bit writer of `ac3`, `avs3_audio`,
  `threegpp` and `vvc_config` are `broadcast_core::bits`'s
  `BitError::into_error`, `BitWriter::write_field` and `bytes_needed`; the
  crate's private copies are gone and the error values are unchanged (#4248).
- The crate depends on `broadcast-core` only. The big-endian field readers it
  used from `broadcast-common` now live in `broadcast_core::wire`, so
  `broadcast-common` is a dev-dependency (tests and two examples) rather than
  a normal one, and an outside project adopting `isobmff` takes the frozen
  contract and nothing else of the workspace.
- A sample plan's `stsd` entries are carried as their exact box bytes
  (`SampleEntry::Raw`) rather than re-serialized from the typed parse, so a
  `colr` ahead of `avcC`, or a QuickTime `vendor` field, survives a rewrite.
  The typed parse is unchanged on `TrackInfo`.
- The reader walks the boxes after the sample data for a seekable source, so
  a trailing `free`/`skip`/`uuid` box is carried; a forward-only source still
  finishes as soon as its samples are exhausted.
- A truncated final `mdat` is reported once, not once per fault site.
- The fragmented walk emits a fragment's `Fragment` step and samples as soon as
  every run of its `traf`s resolves inside the `mdat` payloads it has located,
  instead of first reading the box header after the media. A seekable source
  sees the same `Need`s in a different order; a forward-only source now has the
  `mdat` payload still ahead of it, so `ForwardReader::read_sample` works on a
  fragmented file read from a pipe or socket. A run that addresses data in a
  later `mdat` still resolves once that `mdat` is located.
- `ForwardReader` forces `SampleOrder::File`, documented on the type: a
  `DecodeTime` order across one fragment's tracks is not file order, and a
  forward-only source can only read samples in file order.
- `frag_offsets` addresses a fragment without a slice of the file:
  `sample_ranges_in` / `sample_ranges_in_run` take the parsed `moof`, its
  absolute offset, the `mdat` payload ranges and the run's sample-byte
  allowance; the old whole-file `sample_ranges` is gone. `mdat_ranges` stays
  as the convenience that walks a supplied file.
- `ftyp`/`styp` accept the 64-bit `largesize` and `size == 0` (to-end) box
  forms (ISO/IEC 14496-12:2026 §4.2); the serializer still emits the compact
  form.
- `Ac3SpecificBox` (no longer `Copy`), `DtsSpecificBox`, `OpusSpecificBox`, `Vp9ConfigurationBox`, `FlacSpecificBox` and `MHADecoderConfigurationRecord` gain a public `trailing` field holding the bytes after the layout the box defines, and `AVCConfigurationBox` and `VvcConfigurationBox` keep them privately (`trailing()`, as `HEVCConfigurationBox` does), so a body longer than its layout is rewritten byte-identically instead of losing its tail (#4630). `AVCConfigurationBox` can no longer be built as a struct literal: use `AVCConfigurationBox::new`. `DtsSpecificBox` also gains `reserved`, the five reserved bits of its flags byte, carried as read (a literal needs `reserved: Default::default()`). `AVCDecoderConfigurationRecord` and `VvcDecoderConfigurationRecord` implement `ParsePrefix`, which reports the bytes the record took.
- `init_segment::SampleEntryVariant::Avc1` holds a `Box<AVCSampleEntry>`, like every other large entry (#4630).
- `dvb_file::Accuracy::ApplicationNoMaximum` and `ApplicationWithMaximum` carry a `broadcast_core::reserved::FieldValue<4>` instead of a `u8`; build the value with `Accuracy::from_value` (#4632).
- `Ac3SpecificBox` and `Ec3Substream` gained `reserved` fields (a literal needs `reserved: Default::default()`), and `dovi::pack_config_word` returns a `Result`.
- `codec_entry::EntryChild` and `registry::RegisteredBox` are sealed, and `box_support::SerializeBox` and `box_support::serialize_container` are crate-private. `BoxDef` stays open as the `BoxRegistry` plug-in contract and says so.
- `plan::MovieShell` gained `leading_mdats`, `frag_layout::FragmentLayout` gained `between` and `writer::Layout` gained `leading_mdats`; a literal of any of them needs the new field (#4593).
- `registry::BoxRegistry::parse` and `parse_children` take the reader's `&Limits` (a plain `BoxDef` ignores it), so a `BoxDefWith` box is bounded by caps the caller already supplied (#4606).
- `BoxType`, `ObjectTypeIndication`, `StreamType`, `AvcSps`, `AvcPps`, `AvcSpsExt`, `AvcNalUnit` and `HevcNalUnit` keep their field private: `BoxType::from_bytes` / `get()`, `ObjectTypeIndication::new` / `get()`, `StreamType::new` / `get()`, and for the NAL unit types `new(Vec<u8>)`, `get() -> &[u8]`, `into_inner()` and `From<Vec<u8>>` replace the tuple constructor and `.0`.
- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `TrackId` and `ByteRange` are deleted: use `broadcast_core::ids::TrackId` and `broadcast_core::range::ByteRange` (`offset()`, `len()`, checked `end()`). A box whose declared range ends past the largest 64-bit offset is an `InvalidValue` error. Writing a PTL into a short buffer is `OutputBufferTooSmall`.
- `plan::MovieShell` gained `media_lead` (the `mdat` bytes before the first chunk any track addresses, as a source range) and `plan::BoxPosition` gained `BeforeMoov` (a box between the progressive `mdat` and the `moov` of a movie with `mvex`, which the reader used to attach to the first fragment); a `MovieShell` literal needs the new field. `writer::Layout` gained `media_lead` with `Layout::with_media_lead(len)`, and `ProgressiveWriter::media_lead(bytes)` writes the slack back: a layout that reserves a lead and never writes it fails `finish` (#4526).
- `frag_layout::FragmentLayout` gained `media: MediaPlacement` (`AfterMoof`, `BeforeMoof`): a literal needs the new field. The reader records `BeforeMoof` for a fragment whose samples all sit before its `moof`, and the fragmented writer then writes `mdat` then `moof` with the run offsets recomputed, so a hybrid file whose fragments are written media first (MPEG conformance `10_fragments.mp4`) is rewritten byte for byte instead of refused with `InvalidInput` (#4526).
- `sample_groups::CompactSampleToGroupBox::mapping` (an unbounded expansion) is removed: `mapping_with_limit(max_samples)` is the one lookup (#4583).
- `frag_layout::RunLayout` gained `sample_flags` and `frag_layout::MfraTrackForm` gained `every_sync`, and `writer::Layout` gained `fragments_follow`; a `RunLayout` or `MfraTrackForm` literal needs the new field, and `Layout` is built with `Layout::new` (#4293).
- `writer::SampleAux` gained `encryption_group` (the `seig` entry that replaces `tenc` for the sample); a literal needs the new field, and the reader fills it on `SampleRef::aux` (#4318).
- `Error::LimitExceeded` is the shared `broadcast_core::error::LimitExceeded { what, limit, value }` (a tuple variant) instead of a local `{ what, limit }`, so a caller reads which value passed which limit from one type across the workspace; its message is the shared one (#4489).
- `StillImage::data_bytes` and `StillImage::reemit_into` are deleted: they took the whole file as a slice. A caller streams the item's `data_ranges()` and applies `reemit_plan()` over whatever source it reads ranges from; `test_harness::still_image` holds the whole-slice bridges for tests. The `bounded_input` guard now fails a public function taking `source: &[u8]` (#4331).
- `ProgressiveWriter::header` and `finish` take `&mut self` and hand the `moov` over by value (`Cow::Owned`), so the writer keeps no copy and a consumer that needs owned bytes (transmux's `ProgressiveMuxStage`) copies nothing: a progressive write of a million samples leaves 8.3 MB live (plan 4.0 MB plus one 4.4 MB `moov`) instead of 12.7 MB. The `moov` is taken once (#4360).
- Every bound is the caller's (#4377): `Limits` has no `Default` and no `with_*` builders or accessors: its fields are public and a `Limits` is built by naming all of them, including the new `max_zero_width_trun_samples`, `max_remembered_indexes`, `max_carried_box_bytes`, `max_resync_scan_bytes`, `max_mdat_ranges_per_fragment` and `max_top_level_boxes`. `ReaderConfig` and `ItemReaderConfig` have no `Default`: `ReaderConfig::new(limits)` / `ItemReaderConfig::new(limits)`. `ReaderConfig::{with_carried_boxes, with_resync_scan_limit, carried_boxes, resync_scan_limit}` are gone (the numbers moved into `Limits`; `max_carried_box_bytes: 0` keeps no top-level box). `DEFAULT_*` constants and `movie_fragment::MAX_ZERO_WIDTH_TRUN_SAMPLES` are deleted. `SamplePlan::to_owned_plan` takes the caller's `&Limits`.
- The `Parse` entry points of the boxes that need a bound (`MovieBox`, `TrackBox`, `Udta`, `Meta`, `Ilst`, the fragment boxes) cannot carry one: they bound byte counts by the slice itself and recursion by a fixed stack-safety depth; a caller that holds a limit uses the `*_with_limits` / reader paths.
- `FragmentedWriter::with_mfra`/`with_sidx` take `Option<usize>` (the index window in fragments, `None` for no index) and `set_index_layout` takes the window as a second argument: the caller bounds the fragments an index is built over, the oldest fall out of it and are counted, and the unbounded combination cannot be requested (#4356).
- `FragmentedWriter` kept a record per flushed fragment forever, even with no `sidx`/`mfra` requested. It now keeps nothing unless an index form is set, and only the caller's window when one is (#4356).
- `wire::Writer` calls name the field they write (`Writer::u32(value, what)`), so a short output reports it in `OutputBufferTooSmall.what`.
- `UnsupportedVersion::found` (the shared error kind its error type carries) is `u32`, and `OutputBufferTooSmall` has a `what` field.
- The reader no longer copies the top-level boxes outside `ftyp`/`moov`/`mdat`
  (`free`, `skip`, `uuid`, unknown boxes, a file-level `meta`) by default: a
  demux reads only their headers, so their count no longer grows what it holds.
  A rewrite that must reproduce them asks for them with
  `ReaderConfig::with_carried_boxes(Some(budget))`; the carried bytes stop at
  that budget, a box past it is reported as the new
  `Warning::CarryBudgetExceeded` (`Error::LimitExceeded` under `Mode::Strict`),
  and the plan's `MovieShell::top_level` and a fragment's `layout.before` hold
  only what was carried. 64 trailing 1 MiB `free` boxes held 67 MB before, 18 KB
  in a plain read and 3.2 MB under a 4 MiB budget (#4326).
- The hint statistics boxes (`TrpyBox`, `NumpBox`, `TpylBox`, `DmedBox`, `DimmBox`, `DrepBox`, `TotlBox`, `NpckBox`, `TpayBox`, `PmaxBox`, `DmaxBox`, `TminBox`, `TmaxBox`, and the other boxes of the three statistics macros), `MaxrBox` and `PaytBox` are plain boxes: their `version()` and `flags()` accessors are removed (#4319, #4470).
- `IndexInaccuracy::parse_prefix` is the `broadcast_core::ParsePrefix`
  implementation.
- `item_reader::HDLR` and `metadata::meta::HDLR` are removed: the `hdlr`
  four-CC is `init_segment::HDLR`.
- `MovieHeaderBox::timescale` and `MediaHeaderBox::timescale` are
  `Option<Timescale>`: the box layer carries a wire `timescale` of 0 as `None`
  and writes it back byte for byte (it refused the whole box, and with it the
  `trak`/`moov`), and `raw_timescale()` returns the wire value. The meaning check
  moved to the users: the reader drops a track whose `mdhd` timescale is 0 with
  a dropped-track report (`Mode::Strict`: the same `InvalidValue` error), and
  reads a zero `mvhd` timescale as 1 with `Warning::ZeroMovieTimescale`.
  `ser_timescale` takes `&Option<Timescale>` and serialises 0 for `None`. The
  `emsg` and `sidx` timescales still refuse 0 at parse (#4302).
- `quicktime::AudioChannelLayoutAtom::new` takes a `ChannelLayoutTag` and a
  `ChannelBitmap`; `channel_layout_tag()` returns the typed tag (`.value()` is the
  word), `reserved1()` is `channel_bitmap()`, `reserved2()` is
  `declared_description_count()`, and `descriptions()` returns typed
  `AudioChannelDescription` records instead of bytes (the bytes after the last whole
  description are `trailing()`). `Warning` has the new variant `ChannelLayoutTruncated`.
- `visual_ext::ColourInformationBox` has a new public field `nclc`
  (`Option<NclcColourInfo>`); a struct literal must set it. The seven TN2162
  raw-video codes now parse as `SampleEntryVariant::QuickTimeVideo` instead of
  an opaque entry, and an `alis` self-reference entry as `DataEntry::Alias`
  instead of `DataEntry::Other`.
- A QuickTime `full` `colr` used to serialize without its seven `nclx` bytes;
  it now writes them back (a fix, listed here because the output changes).
- Best effort is now the default for **both** readers: `Mode::Permissive` is
  the default of `Reader`/`ReaderConfig` and `Mode::Strict` is the explicit
  opt-in a validator asks for. A caller that relied on strict-by-default must
  call `with_mode(Mode::Strict)` (`media-doctor` does).
- The readers publish the workspace's one report instead of their own
  vocabulary: `Reader::step` yields `Step::Damage(Damage)` where it used to
  yield `Step::Warning(Warning)`, and `DriverStep::Warning`/`Advance::Warning`
  are now `Damage`; `ItemReader::step` gains `ItemStep::Damage`.
  `reader::Warning`, `image_brands::ImageFinding` and
  `image_brands::BrandFinding` stay as the typed detail and convert with
  `to_damage()`/`From`, which is where the four-character code, byte range and
  recoverability of each report are decided.
- `ItemReaderConfig` is no longer `Copy` (it carries a `DamagePolicy`);
  `Clone`/`PartialEq`/`Eq` remain.
- `Reader::step` ends with `Error::InvalidInput` when a file carrying media
  states no track at all, or carries a `moov`/`moof` nowhere. A still image and
  a file of type declarations alone still finish with `Step::Done`.
- `reader::Warning::UndeclaredTrack { track_id, offset }`: a `moof` carried a
  `traf` for a track the `moov` never declared, so its samples are left out.
  One warning per such `traf`, at the fragment. Previously a silent skip.
- `multiview`: the multiview view-attribute boxes with a defined syntax —
  `ProfileLevelAttribute` (`prfl`/`levl`), `ViewArrayOrder` (`ilvi`/`elvi`),
  `RectangularViewArray` (`rtvi`), `MultiviewSceneInfoBox` (`vwdi`) and
  `MultiviewInformationBox` (`mvci`). `geom`, `plvi` and `spvi` are pinned as
  not applicable: the attribute table states their syntax as Unspecified.
- `nalu_sample_entry::NaluVideoSampleEntry`: the NAL-unit video sample entries
  (`mvc1`…`mvc4`, `svc1`, `svc2`, `svcM`, `mvd1`…`mvd4`, `a3d1`…`a3d4`,
  `hvc2`/`hev2`, `hvt1`, `lhv1`, `lht1`) as one type over the standard visual
  fixed fields, dispatched from `stsd`.
- `image::JpegConfigurationProperty` (`jpgC`), typed both as an item property
  and as a sample-entry box, and `image_sequence::MjpegSampleEntry` (`mjpg`)
  with its `jpeg_configuration()` accessor. `image_sequence::
  AuxiliaryTypeInfoBox` (`auxi`) and the `evir` item reference join the typed
  tables.
- `Av1SampleEntry::codec_type`: the AV1 entry records its four-CC so the Dolby
  Vision `dav1` code can use it (`dva1`/`dvav` join the AVC entry's dispatch).
- The hint statistics boxes and `PaytBox` no longer carry `version()` or
  `flags()`: the clause gives them no version or flags word (#4298).
- `HEVCConfigurationBox` has a private field (the reserved bits), so it is built
  with `HEVCConfigurationBox::new`, not a struct literal (#4304).
- `cenc::ProtectionSchemeInfoBox::original_format` is an `Option`: it is `None` for
  a `sinf` that carries no `frma` (#4305).
- `Av1SampleEntry` gains a public `codec_type` field; a struct literal must
  name it (`av01`).
- `scheme::RestrictedVideoSampleEntry` (`resv`) and
  `RestrictedAudioSampleEntry` (`resa`), and `subtitle_entries::
  TextSubtitleSampleEntry` (`sbtt`, §12.6.3): the restricted sample entries
  keep the base class and expose `restricted_scheme()`; `sbtt` carries its two
  null-terminated MIME strings.
- `transform::TransformSampleEntry` and `IncompleteAudioSampleEntry`: the
  protected (`encf`/`encm`/`encp`/`encs`/`enc3`) and incomplete
  (`icps`/`icpp`/`icpm`/`icp3`/`icpv`/`icpa`) entries, each keeping the base
  class's fixed bytes and the appended `sinf`/`cinf` verbatim, with typed
  accessors for the transform box. `TextMetaDataSampleEntry` accepts `enct`
  and `icpt`, and `XmlSubtitleSampleEntry` records its four-CC so it can carry
  `encu`.
- `hint::RtpoOffsetBox` (`rtpo`), `hint::RolloverCounterBox` (`sroc`) and
  `hint::ObjectDescriptorBox` (`tOD `), the last reusing the `tPAT`/`tPMT`
  section-box definition and joining the MPEG-2 TS entry's typed children.
- `subtitle_entries::XmlSubtitleSampleEntry` gains a public `codec_type`
  field: the entry's four-CC is now carried instead of being rewritten as
  `stpp`, so a protected `encu` entry round-trips. A struct literal must name
  it (or start from `new`).
- `subtitle_entries::XmlSubtitleSampleEntry` gains a public `trailing` field:
  the bytes after its last complete child box — a header cut short by the
  entry's own size, or a region too small to frame one — are carried instead of
  being dropped on a rewrite. A struct literal must name it (or start from
  `new`).
- `threegpp`: the 3GPP TS 26.244 code points — `ThreeGppAudioEntry`
  (`samr`/`sawb`/`sawp`/`sevs`, with `AmrDecoderSpecificBox` and
  `AmrwbPlusDecoderSpecificBox`), `H263SampleEntry` and
  `H263DecoderSpecificBox` (`s263`/`d263`), `CvoSampleEntry` (`3gvo`),
  `ThreeGppSimpleEntry` (`3glo`/`3gor`), the fragment adjustment boxes
  `tfad`/`tfma`, `ServiceProtectionDescriptionBox` (`spdb`),
  `ApplicationDataUnitInfoBox` (`3gau`), and the user-data boxes
  `clsf`/`coll`/`kywd`/`rtng`/`urat`/`thmb`/`orie` (the last with the 1-bit
  `Pan_indication` packed as the table states). All are reachable from
  `sample_entry_variant` and `metadata::UdtaChild`.
- `quicktime::QuickTimeVideoEntry`: every registered QuickTime video sample
  description (`apco`/`apcs`/`apcn`/`apch`/`ap4h`/`ap4x`, `jpeg`, `SVQ1`,
  `h263`, `png`, …) as one type over the standard 78-byte video description,
  dispatched from `stsd`, with child atoms kept verbatim; the QuickTime sound
  entries `QDM2`/`QDMC`/`Qclp`/`agsm`/`vdva` join `SoundEntry`'s dispatch.
- `subtitle_entries::C708` and `ClosedCaptionSampleEntry::codec_type`/
  `with_codec_type`: the CEA-708 closed-caption video sample description, the
  same structure as `c608` (QuickTime File Format, "Closed captioning sample
  description").
- `visual_ext::ColourType::Full`: the QuickTime `full` colour type, whose body
  is the `nclx` parameter block with the full-range flag set.
- `quicktime::PreloadBox` (QuickTime track loading settings, `load`), surfaced
  as `reader::TrackInfo::preload`.
- `compressed::CompressedBox`: the four compressed top-level boxes `!mov`,
  `!mof`, `!six` and `!ssx` (ISO/IEC 14496-12:2026 §8.16), one definition over
  the replacement-type map, with the payload and header form kept verbatim.
- `segments::TrackTypeBox` (`ttyp`, §8.3.5): the track brand list with
  `FileTypeBox` payload syntax.
- `metadata::Itunsmpb` and `Metadata::itunsmpb`: the iTunes `iTunSMPB`
  freeform item's priming, padding and original sample count, parsed from its
  hex text (a de-facto format, cited in the module). The typed view borrows
  nothing; the item itself still round-trips byte for byte.
- `sample_groups::GROUPING_TYPE_PROL` and `SgpdEntry::Prol`: the audio
  pre-roll sample group description (§10.1), with `SgpdEntry::pre_roll_samples`
  reporting a negative `roll` or positive `prol` distance as the decoder
  pre-roll it states.
- `reader::TrackInfo::pre_roll`: the track's decoder pre-roll requirement in
  samples, from its `roll`/`prol` sample group (§10.1); and
  `reader::TrackInfo::itunsmpb`: the file's iTunes gapless facts, a per-track
  item taking precedence over a movie-level one that applies only when the
  file has one audio track.
- **Every reserved or fixed field the box audit reached is now carried.** The
  movie, track and media headers (`MovieHeaderBox` `reserved`/`pre_defined`,
  `TrackHeaderBox` `reserved`/`reserved_2`/`reserved_3`, `MediaHeaderBox`
  `quality`, `SoundMediaHeaderBox` `reserved`), `SegmentIndexBox`
  `reserved`, `TrackFragmentRandomAccessBox` `reserved_widths`,
  `MovieFragmentHeaderBox` `version`/`flags`, `TrackFragmentHeaderBox`
  `version`, `MediaDataBox` `largesize`/`to_end`, `Av1ConfigurationBox`
  `reserved`, `ImageRotation`/`ImageMirror` reserved bits, and the item entry's
  final-string terminator hold what the file said instead of being rewritten.
  A struct literal must state the new fields (`Default::default()` is the
  spec-fill). Version bytes the headers used to normalise to 0/1 are carried
  too.
- **One opaque-child carrier.** `isobmff::sample_entries::OpaqueBox` is gone:
  the sample entries' `extra_boxes` are `box_support::OpaqueBox` like every
  other container's, so a child written with `size == 0` or `size == 1` +
  `largesize` keeps that form instead of being normalised to the compact one.
- **`subs` version 2 and `ssrt` carry every bit of their wire state.**
  `SubsampleProperties` gains a `reserved` field for the two reserved bits of a
  version-2 `subs` property byte (three in an `ssrt` entry),
  `SubSampleInformationBoxV2` gains `reserved` for the six after
  `is_short_ref`, and `SubSampleReferenceTableBox` gains `version`, which was
  hard-coded to 0 on write. A struct literal must state them (parsed values
  carry them already).
- **A structural box carries the bytes its declared table does not account
  for.** `DataReferenceBox`, `SampleDescriptionBox`, `SampleSizeBox`,
  `SampleAuxInfoSizesBox`, `SegmentIndexBox`, `TrackFragmentRandomAccessBox`,
  `ItemPropertyAssociationBox`, `TrackFragmentHeaderBox`,
  `TrackFragmentRunBox` and `ChannelLayoutBox` gain a private `trailing`
  field: bytes after the box's last declared field are kept verbatim and
  written back, so the round trip is exact and the reader still gets the
  table. A declared count or size that runs past the box is still a typed
  error, as is a FullBox version the crate does not model. Build one through
  its `new` (and `with_trailing`), and read the carried bytes through
  `trailing()`; a struct literal can no longer name every field.
- **Sample entries keep every parsed byte on a rewrite.** The audio sample
  entries (`Mp4aSampleEntry`, `Ac3SampleEntry`, `Ec3SampleEntry`,
  `Ac4SampleEntry`, `OpusSampleEntry`, `FlacSampleEntry`, `MhaSampleEntry`,
  `DtsSampleEntry`) and the `stpp`/`wvtt` subtitle entries gain a
  `reserved: [u8; 6]` field carrying the `SampleEntry` `reserved[6]` block
  instead of rewriting it as zeros. `SoundEntry`, the audio entries and
  `TimecodeEntry` gain a `trailing: Vec<u8>` field: a child whose declared size
  runs past the entry is kept verbatim there rather than being shortened and
  re-emitted with the clamped length. A sample entry written with `size == 0`
  stays opaque, and a stub shorter than its declared size is a typed error.
  Construct a new entry with the type's `new`/builder (or set `reserved` to
  zeros and `trailing` to empty), not a struct literal. `UdtaText` gains a
  `plain_nul_terminated` field: a plain `udta` text atom (one without the `©`
  prefix) is a NUL-terminated string, and a source that omitted the NUL no
  longer gains one on a rewrite.
- **The HEIF 2025 boxes carry their whole wire state.** `CodingConstraintsBox`
  carries the 26 `reserved` bits after `max_ref_per_pic`, each
  `RegionAnnotationAssociation` the five bits before its
  `annotation_container_type`, each `ColourFormatInput` the seven bits before
  its `is_packed_flag`, `StereoAggressor` the `sub_type_present` bit (a
  signalled-but-empty URI no longer loses its bit and terminator), and
  `RegionSampleEntry` its `reserved` block, sibling children and any child
  bytes a walk cannot represent, so an `rgan` entry no longer rewrites its
  reserved block or re-frames a truncated tail. `RegionSampleEntry::new` is a
  plain `fn`. An `md5i` stating a non-zero `version` no longer parses, and a
  clause-6.5 property whose FullBox `version`/`flags` the clause fixes at zero,
  or whose body runs past its last field, is a typed error instead of being
  rewritten without them. `ColourFormatEnhancement::serialized_len` reports the
  byte its `serialize_into` writes.
- **`StillImage::tone_map_inputs` returns `ToneMapInputs`**: the base and gain
  map items plus the typed gain map metadata when the body carries the modelled
  layout. Callers that destructured the old pair use `ToneMapInputs::base` and
  `ToneMapInputs::gain_map`.
- `nalu_types::HevcNalArray` gained a `reserved` field: real files (libheif)
  set the bit the `hvcC` array header declares reserved, and dropping it made
  a HEIF item property fail the byte-exact round trip. `HevcNalArray::new`
  keeps writing 0; a parsed array keeps the bit it read.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `registry::BoxDef` and `registry::RegisteredBox` require `Send + Sync`, so a `Reader` holding registered values can cross threads (a tokio task) and one registry can serve many readers.
- `writer::FragmentOptions` gains `layout` and `position`, `writer::FragmentTrack` gains `trex`, and `writer::Fragment` gains `moof_offset`.
- `writer::FragmentedWriter::trailer` appends the regenerated `mfra` when the index layout asks for one.
- `Error::QuickTimeOnly` and `SampleEntryVariant::is_quicktime_only` are
  removed: every QuickTime sample entry this crate parses now serialises.
- `FileType` gains `emit_ftyp`; `TrackSetup` gains `gmhd` and `references`;
  `VisualSampleEntryFields` gains `reserved`, `pre_defined_and_reserved` and
  `trailing`; the AVC, HEVC and VVC sample entries gain `config_position`.
- `MediaInformationBox` gains `nmhd`, `hmhd` and `vvhd` fields, and
  `SchemeInformationBox` gains `spki`. A downstream struct literal of either
  must list the new field (`MediaInformationBox::new` and the parsed tree set
  it). `SampleEntryVariant` gains `Metx`, `Text`, `Urim` and `Mebx` (the enum
  is `#[non_exhaustive]`, so only a match needs a catch-all).
- `TrackInfo` gains `media_header` and `subtracks` (`#[non_exhaustive]`).
- `Metadata::item` is renamed `Metadata::get`.
- `SampleRef` carries CENC per-sample data in `aux` (`Option<SampleAux>`), so
  it is no longer `Copy` (it stays `Clone`); `SampleRef::aux` is `None` for a
  progressive sample and for a constant-IV track.
- `frag_offsets::FragmentSampleRange::{start, end}` are `u64` as on the wire,
  `frag_offsets::MdatRange` holds `u64` offsets and is built with
  `MdatRange::new` / read with `start`/`end`, and `sample_bytes_budget` takes
  and returns `u64`.
- `Error::SampleDataBudgetExceeded::limit` is `u64`, matching the offsets and
  byte counts it bounds.
- The box walkers are consolidated into one iterator. `BoxRef`, `ClampedBox`,
  `box_iter`, `clamped_boxes`, `find_top_box`, `find_child_box`, `child_boxes`,
  `walk_children`, `ChildBox`, `box_support::box_body`, `is_four_cc`,
  `child_extent`, `child_extent_in`, `encode_box_header` and
  `write_compact_box_header` are removed. Use `BoxItem`/`BoxIter` (with
  `BoxIter::new` or `BoxIter::clamped`), `BoxItem::children`, `find_box`,
  the single `box_types::box_body`, `BoxType::is`, `write_box_header` and
  `write_full_box_header`. Wire bytes and parsed results are unchanged.
- New crate. Nothing was released before this entry, so there is no previous
  path to break.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `MovieBox`, `TrackBox`, `Meta`, `Ilst`, `Udta`, `Gpmf`, `oma_drm::DiscreteHeadersBox` and `oma_drm::ContainerBox` implement `broadcast_core::ParseWith` over the caller's `Limits` (`GpmfLimits` for `Gpmf`) and no longer implement `Parse`; `Meta::parse_with_limits`, `Ilst::parse_with_limits` and `Udta::parse_with_limits` are the trait's `parse_with`. `Limits::for_slice`, `SLICE_PARSE_DEPTH` and `SLICE_PARSE_TRUN_SAMPLES_WITHOUT_FIELDS` are deleted: the library no longer derives a limit from the slice length or a constant. `MovieFragmentBox::parse_body`, `TrackFragmentBox::parse_body` and `TrackFragmentRunBox::parse_body` (which drew on a fixed zero-width budget) are deleted: use `parse_body_budgeted` with the caller's `Limits::max_zero_width_trun_samples`. `TrackInfo::from_trak`, `writer::fragmented::protect_media_segment` and `protect_media_segment_grouped` take a `&Limits`, and `coverage::TypedBox::proves` takes one. `smooth::fragment_track_id` reads the first `tfhd` without decoding the fragment's runs, so a malformed `trun` no longer fails it.
- `cenc::CencScheme` is no longer re-exported; import `broadcast_core::cenc::CencScheme` (#4560).

### Fixed

- Tests cover the checked-width refusal of `hvcC` `bit_depth_chroma_minus8`, `tenc` crypt/skip blocks, Dolby Vision profile and level, and `ddts` fields (#4622).
- `hvcC` (`HEVCDecoderConfigurationRecord`) refuses a field wider than its bits (`general_profile_space`, `general_profile_idc`, `min_spatial_segmentation_idc`, `parallelismType`, `chroma_format_idc`, both bit depths, `constantFrameRate`, `numTemporalLayers`, `NAL_unit_type`) and a `lengthSizeMinusOne` outside 0, 1 and 3 with a typed error instead of masking it, so a record `parse` refuses can no longer be written (#4615).
- The same masking is removed from every other serializer that packed a field with `& MASK` or a bare shift: `av1C`, `avcC` (`lengthSizeMinusOne`, `tran`), `tenc`, `ddts`, `dvcC`/`dvvC` (`pack_config_word`), `dfLa`, `aedb`, `iloc`, `esds`/`iods` descriptors, the hint boxes (`tssy`, `tsti`, section and RTP packet fields), `padb`, `subs`, `vvcC` (its writer now relies on the checked bit writer), the multiview and `ster` reserved runs and the LCT header; an over-range value is `Error::FieldOverflow`.
- The `hvcC` box keeps the bytes after its last NAL array (`HEVCConfigurationBox::trailing`) and writes them back (#4622).
- The 3GPP `rtng` and `clsf` boxes read and write the language word after the entity, criteria and table fields, as Tables 8.7 and 8.8 of TS 26.244 lay them out; `language()`, `rating_entity()`, `rating_criteria()`, `classification_entity()` and `classification_table()` returned the wrong bytes before. The language word is written through `fit_mask` (a value above 15 bits no longer clobbers the pad bit) (#4616).
- `dac3` and `dec3` carry their reserved bits (`Ac3SpecificBox::reserved`, `Ec3Substream::reserved`) so a box whose reserved bits are set is written back byte for byte (#4619).
- `dec3` refuses a substream whose `chan_loc` disagrees with `num_dep_sub` instead of writing zero or dropping it (#4622).
- A carried top-level box that extended to the end of the source file (`size == 0`) is written with its length unless it is the last box of the file, so it no longer swallows the `mdat` and fragments the rewrite places after it; an `stsc` run that declares more samples than the track has is trimmed to the samples that exist instead of refusing the rewrite (#4593).
- A sample of this file is never yielded past the end of the input: a track that mixes local and external data references is checked per sample, a fragment run beyond the input is cut and reported, a `dref` entry too short to hold its flags is read as this file's (and reported as `unknown-data-reference`) rather than as another file, and a fragment whose `senc` cannot be read is dropped with a report instead of ending the read (#4554).
- The `csgp` flag bits are read from the low byte of the flag field (`index_msb_indicates_fragment_local_description` is bit 7, `grouping_type_parameter_present` bit 6, the size codes bits 5 to 0) as ISO/IEC 14496-12:2026 §8.9.5.1 lists them, not from bit 16 and up; the constructed test uses the transcription's flags (#4318).
- A fragment without a `tfdt` in a hybrid movie continues the timeline where the `moov` tables end instead of at time zero, so its samples and the `tfra` times built from them state the real decode time (#4293).
- A fragment layout that leaves `sample_flags` to the `trex`/`tfhd` default, or states them per sample, is written back as stated: the check compares the sync state, and the run's own flag words are kept (`RunLayout::sample_flags`) instead of the canonical sync and non-sync words (#4293).
- `FragmentedWriter::set_movie_shell` takes each track's `trex` defaults from the shell's `mvex`, so a layout that leaves a field to them is checked against what the source declared (#4293).
- A rewritten `mfra` lists every sync sample of a fragment when the source's `tfra` does (`MfraTrackForm::every_sync`), not only the first (#4293).
- A progressive protected track's `senc` is read in place: the cursor decodes one entry per step at a byte offset instead of expanding every sample into two heap vectors (a million-sample track held 58.7 MB, now under 1 MiB), and a `senc` that cannot be used in a tolerant walk is reported as a sample-table defect instead of being dropped without a word (#4330).
- A `minf` media header (`vmhd`, `smhd`, `nmhd`, `hmhd`, `vvhd`, `sthd`) whose typed form cannot hold its bytes is kept opaque in its own position, as `gmhd` is, so the `minf` writes back byte for byte instead of failing with a child-order error; a malformed `sthd` no longer fails the whole file in best-effort mode (#4487).
- A progressive `senc` whose declared entry count differs from the sample count is refused from its header, before the per-sample IV-size table of a `seig` track is built from the sample count (#4330, partly: the entries are still expanded per sample).
- The blocking drivers grow their buffers as bytes arrive instead of zero-filling the declared size first: a pipe that declares a 200 MiB `moov` and ends costs what it delivered (`driver::read_up_to`) (#4329).
- `ItemReader` records at most `Limits::max_top_level_boxes` top-level boxes for the byte-exact re-emit; a file with more is `Error::LimitExceeded` instead of one held record per box (#4332).
- A queued fragment is resolved again only when an `mdat` has arrived since the last attempt (it was retried on every step, quadratic over a run of empty `mdat` headers), and a fragment keeps at most `Limits::max_mdat_ranges_per_fragment` payload ranges: past it the fragment is ended with what it has (#4327).
- `Reader::identified_media` is released at the first `moof` and no later `imda` is kept, so a long fragmented stream no longer grows it by one entry per fragment (#4328).
- A `gmhd` whose `tcmi` carries bytes after its font name is kept opaque in its `minf`, so the progressive writer re-emits the source bytes (#4465).
- A zero `mvhd` timescale read best effort is computed with as 1 only where
  the reader uses it (`Reader::movie_timescale`, the derived movie duration);
  the stored `mvhd`, and so the plan's `MovieShell::mvhd`, keeps the wire zero,
  so a rewrite from the plan writes it back instead of a timescale of 1 (#4456).
- A fragment sample's `seig` group is mapped only by its `traf`'s own `sbgp`,
  then the `traf` `sgpd` default, then the `stbl` `sgpd` default (ISO/IEC
  14496-12:2026 §8.9.4). The `stbl` `sbgp` runs, which number the track's
  samples, were applied to fragment samples by their place in the fragment, so
  a hybrid file took the wrong key or failed the fragment (#4457).
- The item reader resolves each item's data once, in dependency order, so a
  chain of items built from the previous one (`construction_method` 2) no
  longer costs 2^N calls, and an item's resolved data stays within the
  caller's `Limits::max_metadata_item_bytes` (summed length) and the new
  `Limits::with_max_item_ranges` (range count, unlimited by default). An item
  past either is dropped and reported as `ImageFinding::ItemDataDropped`; the
  rest of the image stays readable, and `StillImage::data_bytes` never
  allocates past the bound. 65 535 overlapping extents resolved to 268 MB
  before; a 20-item doubling chain held 524 288 ranges in its head item (#4459).
- The reader charges the `moof`s waiting for their `mdat` by the `trun`
  samples they decode to, not by their size in the file, against the caller's
  new `Limits::with_max_fragment_samples` (unlimited by default). The count is
  checked before a `trun`'s samples are allocated, and a run past it is
  `Error::LimitExceeded { what: "fragment samples" }`: 48 queued 30-byte
  `moof`s of 65 536 zero-width samples held 126 MB before and stop at 5 MB
  under a two-`moof` bound (#4325).
- `dac3` and `dec3` serialisation no longer masks a field wider than its bits
  (`fscod`, `bsid`, `bsmod`, `acmod`, `bit_rate_code`, `data_rate`, ...): it is
  `Error::FieldOverflow`. The `orie` box writes through the same checked writer.
- The fragmented writer no longer drops the `edts` a source `trak` carried
  when it rewrites that track's init segment (whole-file fuzz, #4280).
- The progressive writer keeps the version a source `tkhd` or `mdhd` stated: only
  a version 0 header whose duration no longer fits 32 bits becomes version 1, so
  an unrecognised version is carried, not rewritten as 1 (#4280).
- The reader resolves a fragment whose runs address the `mdat` just before its
  `moof` through an absolute `base_data_offset` (seekable source): every
  fragment of such a file was reported as malformed and the last as truncated,
  and none of their samples played (#4303).
- A track whose `mdhd` timescale is 0 (or whose `trak` cannot be read for any
  other single bad field) is dropped and reported as a dropped track, and the
  read carries on even when it was the movie's only track: a best-effort read
  no longer ends with "the movie states no track" for a movie whose every
  `trak` was unreadable (#4302).
- A track whose sample entry names a `url `/`urn ` data reference without the
  self-contained flag no longer has its offsets resolved against this file:
  its samples are yielded as `SampleLocation::External`, the track is reported
  once at its `dref` (`external-data-reference`), and the sample tables are not
  bounded by this file's length. The samples were dropped, reported as a
  truncated `mdat`, or read from the wrong box (#4301).
- A protected track with `seig` key rotation is read: it was dropped (or, with
  the groups in a `traf`, the read ended with `Error::UnsupportedFeature`).
  Its samples carry their group entry, and each `senc` entry is read at its
  group's IV width rather than the `tenc` default (#4300).
- The hint statistics boxes (`trpy`, `nump`, `tpyl`, `totl`, `npck`, `tpay`,
  `maxr`, `dmed`, `dimm`, `drep`, `tmin`, `tmax`, `pmax`, `dmax`) and `payt` are
  plain boxes, as ISO/IEC 14496-12:2026 §9.1.5 declares them, not FullBoxes, so a
  hinted file's `hinf` and `udta` read and write back byte for byte (#4298).
- `iods`: the descriptor's serialised length counts the size-field width it was
  read with, so an `iods` written with the four-byte expanded `sizeOfInstance`
  form no longer fails to serialise for want of three bytes (#4299).
- `hvcC`: the five `reserved` runs are read into `HvcCReserved`
  (`HEVCConfigurationBox::reserved`) and written back as read, so a record whose
  writer left them zero is no longer rewritten with ones (#4304).
- `sinf`: a `sinf` without `frma` (the entries of an `ipro`, where §13.4.2 asks
  for the `frma` only in a protected sample entry) no longer reads its `schm` as
  the original format and writes it back as a `frma`; the children are read by
  type, wherever the `frma` sits, and `OriginalFormatBox::parse` refuses a box that
  is not a `frma` (#4305).
- `iloc`: an item with several extents and a zero-width extent offset or length is
  read (the item-construction extents of a derived image carry only an index);
  only extents that occupy no bytes at all, which cannot be bounded, are refused
  (#4306).
- `rtng`: the rating text runs to its terminator (a 16-bit one when the text
  starts with a UTF-16 byte order mark) and the terminator with any padding after
  it is kept (`MediaRatingBox::terminator_and_padding`), so a padded or UTF-16
  rating is typed and written back byte for byte (#4307).
- `clsf`, `coll`, `kywd` (per keyword) and the plain `udta` text atoms (`titl`,
  ...) keep the terminator and zero padding after their text and read UTF-16 text
  (byte order mark first) up to its 16-bit terminator, as `rtng` does, so a padded
  or UTF-16 text is typed and written back byte for byte. `UdtaText::plain_nul_terminated`
  is replaced by `plain_tail`.
- A QuickTime `full` `colr` wrote back without its seven `nclx` bytes; it now
  round-trips.
- `cenc::SchemeTypeBox` carries the bytes after `scheme_version` when its
  `scheme_uri` flag is clear (new public field `trailing`), so a `schm` whose
  flag was cleared writes back to its own bytes instead of dropping them; the
  box leaves the past-fields rewrite pin. Found by the box audit on GPAC's ISMA
  file, whose `schm` carries a URI.
- `vpcC` read its 24-bit flags as a 32-bit word that swallowed `profile`, so
  a non-zero profile was written back as flags 1.
- An `imda` whose declared size cuts its identifier no longer stops the
  reader: it is skipped and reported like any box that only locates media.
- **The item reader carries the bytes it cannot frame instead of dropping
  them.** A top-level box whose size (or `largesize`) cannot hold its own
  header, a header the input cuts, and a `meta` child the input cuts are kept
  verbatim in their source position with an `ImageFinding::TrailingBytes`
  naming the box, offset and length, so `StillImage::reemit_into` reproduces
  the input byte for byte; `Mode::Strict` still refuses each with a typed
  error (`Error::BoxSizeUnderflow` for the size). A `largesize` of 0 used to
  be kept as a zero-length payload and drop the bytes it claimed; the
  `isobmff_item_reader` target's round-trip assertion found it.
- **A top-level header whose size puts its end past `u64::MAX` is an overrun
  of the input** (clamped or skipped like any other) instead of an
  `InvalidInput` refusal, one whose size cannot hold its own header (a `uuid`
  box shorter than its extended type) is skipped by the resynchronising walk,
  a `moov` clamped to the input whose bytes cannot describe a movie is skipped, and a best-effort `moov` with no child it can frame
  is refused as a movie with no track rather than as a missing `mvhd`.
- **A `sidx`, `ssix`, `mfra`, `ftyp`, `otyp` or `etyp` that cannot be parsed
  no longer fails a best-effort read.** None is needed to play the samples:
  the box is reported as `UnrepresentableBox` at its own byte range and the
  walk continues; a seek that needed the `mfra` is `Error::NoIndex`.
- **A second file-level `meta` box is carried, not refused.** The item reader
  uses the first; a later one keeps its file position and re-emits byte-exact,
  reported as `ImageFinding::ExtraMetaBox`. It used to be a typed error,
  because only one body was kept. The whole-file round-trip assertion the
  `isobmff_item_reader` fuzz target makes found the original rewrite; the
  345-byte input stays as a regression test.
- **A fixed-layout box refuses bytes its declared fields do not account
  for.** `btrt`, `tims`, `tsro` and `snro` wrote back only the fields their
  clause lists, so bytes past them were dropped on the way out. Each is now a
  typed error, and the reader that meets one keeps it opaque. The box audit's
  new trailing-byte pass appends four bytes past every occurrence's last
  declared field and requires a carry or a refusal; the boxes that still do
  neither are pinned in `tests/it/box_audit.rs`.
- **A box whose declared table leaves bytes over keeps them.** `dref`, `stsd`,
  `stsz`, `saiz`, `sidx`, `tfra`, `ipma`, `tfhd`, `trun` and `chnl` used to
  drop those bytes on the way out (and a sample-info table a non-zero default
  rules out was silently ignored); they are now carried verbatim. `chnl` still
  refuses a FullBox version above 1 and a tail shorter than a byte. `cprt`
  keeps its language field unmasked. The new `tests/it/box_audit.rs` walks
  every committed media fixture, flips each byte of each typed box's fixed
  part, and requires parse -> serialize identity or a typed error; it found
  and pinned these.
- **A `meta` child keeps the header form it was written with.** A child using
  `size == 0` or `size == 1` + `largesize` was re-emitted with the compact
  length, changing bytes the reader had accepted;
  `isobmff_item_reader` found it on a 93-byte input, kept as a regression
  test.
- **A visual sample entry's opaque child keeps its header form.** A child of
  an `avc1`/`hvc1`/`vvc1` entry written with `size == 0` or `size == 1` +
  `largesize` was re-emitted with the compact length.
- **`subs` version 2 and `ssrt` keep their reserved bits, and `ssrt` its
  FullBox version.** The reserved bits were dropped and `ssrt` was always
  written as version 0, so a rewrite changed bytes it had parsed.
- **`sgpd` writes the `default_length` the file stated.** The serializer
  re-derived it from the entries: a version-1 box whose `default_length` was 0
  with uniform entries came back in the shared-length form, and a non-zero
  value with no entries came back as 0. `default_length` is now carried, 0
  still means a per-entry `description_length` prefix, and a shared value that
  disagrees with an entry's width is a typed error. A box you build must state
  `default_length` itself instead of leaving it 0 for the serializer to fill
  in.
- **A `udta`/`meta`/`ilst` child written with `size == 0` or `size == 1` +
  `largesize` keeps that header form.** A typed child serialises the compact
  header, so such a child now stays opaque and is re-emitted verbatim.
- **A sample-entry child box is never shortened and re-emitted.** One
  `box_support::capture_children` walk serves the sample entries and the
  QuickTime `tapt`/`gmhd`/`wave` atoms: a child that runs past its region is a
  typed error, and the codec-config search no longer returns a box clamped to
  the buffer end (which a rewrite emitted at a length the file never stated).
  `ColourFormatEnhancement` also refuses a body with bytes past its last input.
- An `md5i` integrity box whose body ends right after an `sgpd` `input_4cc`
  indexed past the body and panicked; the missing grouping type is now the
  typed buffer error it should be. Found by the `isobmff_item_boxes` fuzz
  target, with its artifact as the regression case.
- The still-image reader resolved an item stored in `idat` (`construction_method`
  1) to the wrong absolute offset whenever `idat` was not the `meta` box's first
  child. The offset now accumulates the bytes consumed by preceding children,
  so a real tiled HEIC's `grid` body is read from its own `idat` range.
- **A truncated `aepp` coordinate triple is an error, not a panic (#4179).**
  The audio element positioning box read its three azimuth values with an
  unchecked reader, so a body that set the azimuth-present flag without
  carrying the values panicked out of the parser (the `isobmff_tier34_boxes`
  fuzz target found it in ten seconds). The parser now asks for the whole
  triple first and returns the typed short-buffer error;
  `tests/it/fuzz_regressions.rs` feeds the artifact's own bytes back through
  the same entry point.
- **A rewritten fragmented init keeps its empty `stsz`'s constant
  `sample_size` (#4148).** A source `stsz` with `sample_count == 0` and a
  non-zero constant `sample_size` (value 1 in a real MPEH-G init segment) was
  rebuilt with `sample_size == 0`, so the init segment did not round-trip. The
  fragmented writer now carries the source's constant size into the empty
  `stsz` it rebuilds.
- **The reader keeps every `moof` queued ahead of its `mdat` (r05-W26).** A
  fragment written the CMF2 way (one `moof` per track, then one `mdat` holding
  both tracks' data, §8.8.4) used to overwrite the previous pending `moof`, so
  the first fragment's samples were silently dropped. The reader now holds the
  queued `moof`s, counts their bytes against `Limits::max_fragment_bytes`
  (exceeding it is the existing `LimitExceeded`), and resolves and emits each
  one in file order once the following `mdat`(s) arrive, on both a seekable and
  a forward-only source. `tests/it/reader_fragmented.rs` rewrites a real
  two-track fragment into that shape and reads every sample back through
  `FileReader` and `ForwardReader`.
- `TrackId::next` saturates at `u32::MAX` instead of panicking on a crafted
  `track_ID` (fuzz finding on `isobmff_whole_file`).
- A `SampleEntry::Raw` whose bytes use the `size == 0` ("to end of container",
  §4.2) or `largesize` forms is written back in that form instead of being given
  an explicit 32-bit length (fuzz finding).
- A progressive rewrite keeps the `tkhd`/`mdhd` version the source stated
  instead of normalizing it to 0 (fuzz finding).
- A fragment run that uses a non-default `stsd` entry states it in
  `tfhd.sample_description_index`, so a reader sees the same
  `description_index` it started with (fuzz finding). `SampleMeta` gains
  `description_index` (default 1, which omits the field and keeps every
  existing golden byte-identical), and `media_fragment_run` takes it as the
  optional per-`traf` value; a run whose samples disagree is an error.
- **A `uuid` item reference and a `uuid` entity group are preserved with
  their extended type instead of failing.** Both keep their 16-byte usertype
  and round-trip byte-identically.
- A `sinf` whose body is shorter than its `frma` reports `BufferTooShort` with `have` the body length (it reported the whole box length, 16 where the body held 8) (#4319).
