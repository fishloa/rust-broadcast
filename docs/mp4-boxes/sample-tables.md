# Sample tables and sample groups

Boxes that locate, time and group samples; the group entries are on the sample-groups page. Generated: see the [index](../MP4-BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-sample-tables (tools/gen-mp4-boxes-doc.py) -->
26 boxes.

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `co64` | Chunk Large Offset Box | [`ChunkLargeOffsetBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.ChunkLargeOffsetBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.7.5 | read + write |  |
| `csgp` | Compact Sample-to-Group Box | [`CompactSampleToGroupBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.CompactSampleToGroupBox.html) | accessors: `flags`, `grouping_type`, `grouping_type_parameter`, `index_bits`, `index_msb_indicates_fragment_local_description`, `patterns`, `version` | §8.9.5 | read + write |  |
| `cslg` | Composition To Decode Box | [`CompositionToDecodeBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.CompositionToDecodeBox.html) | `version`, `flags`, `composition_to_dts_shift`, `composition_start_time`, `composition_end_time` | ISO/IEC 14496-12:2026 §8.6.1.4 | read + write |  |
| `ctts` | Composition Offset Box | [`CompositionOffsetBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.CompositionOffsetBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.6.1.3 | read + write |  |
| `elst` | Edit List Box | [`EditListBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.EditListBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.6.6 | read + write |  |
| `mfra` | Movie Fragment Random Access Box | [`MovieFragmentRandomAccessBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.MovieFragmentRandomAccessBox.html) | private fields, no accessors | ISO/IEC 14496-12:2026 §8.8.9.1 | read + write |  |
| `mfro` | Movie Fragment Random Access Offset Box | [`MovieFragmentRandomAccessOffsetBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.MovieFragmentRandomAccessOffsetBox.html) | `version`, `flags`, `parent_size` | ISO/IEC 14496-12:2026 §8.8.11 | read + write |  |
| `padb` | Padding Bits Box | [`PaddingBitsBox`](https://docs.rs/isobmff/latest/isobmff/sample_tables_extra/struct.PaddingBitsBox.html) | accessors: `flags`, `padding_bits`, `sample_count` | ISO/IEC 14496-12:2026 §8.9.5 | read + write |  |
| `prft` | Producer Reference Time Box | [`ProducerReferenceTimeBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.ProducerReferenceTimeBox.html) | `version`, `flags`, `reference_track_id`, `ntp_timestamp`, `media_time` | §8.14.5.3 | read + write |  |
| `sbgp` | Sample To Group Box | [`SampleToGroupBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.SampleToGroupBox.html) | `version`, `flags`, `grouping_type`, `grouping_type_parameter`, `entries` | §8.9.2.2 | read + write |  |
| `sdtp` | Sample Dependency Type Box | [`SampleDependencyTypeBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.SampleDependencyTypeBox.html) | `version`, `flags`, `entries` (bytes) | §8.6.4.2 | read + write | payload kept as bytes |
| `sgpd` | Sample Group Description Box | [`SampleGroupDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.SampleGroupDescriptionBox.html) | `version`, `flags`, `grouping_type`, `default_length` | version >= 2, §8.9.3.2; the 2015 edition called it | read + write |  |
| `sidx` | Segment Index Box | [`SegmentIndexBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.SegmentIndexBox.html) | `version`, `flags`, `reference_id`, `earliest_presentation_time`, `first_offset`, accessors: `raw_timescale`, `trailing` | ISO/IEC 14496-12:2026 §8.14.3 | read + write |  |
| `srat` | Sampling Rate Box | [`SamplingRateBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.SamplingRateBox.html) | `version`, `flags`, `sampling_rate` | ISO/IEC 14496-12:2026 §12.2.3.1 | read + write |  |
| `ssrt` | Sub-sample Reference Table Box | [`SubSampleReferenceTableBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.SubSampleReferenceTableBox.html) | `version`, `flags`, `entries` | §8.7.10 | read + write |  |
| `stco` | Chunk Offset Box | [`ChunkOffsetBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.ChunkOffsetBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.7.5 | read + write |  |
| `stdp` | Degradation Priority Box | [`DegradationPriorityBox`](https://docs.rs/isobmff/latest/isobmff/sample_tables_extra/struct.DegradationPriorityBox.html) | accessors: `flags`, `priorities` | ISO/IEC 14496-12:2026 §8.9.5 | read + write |  |
| `stsc` | Sample To Chunk Box | [`SampleToChunkBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.SampleToChunkBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.7.4 | read + write |  |
| `stsg` | Sub Track Sample Group Box | [`SubTrackSampleGroupBox`](https://docs.rs/isobmff/latest/isobmff/sample_tables_extra/struct.SubTrackSampleGroupBox.html) | accessors: `flags`, `group_description_indices`, `grouping_type` | ISO/IEC 14496-12:2026 §8.9.5 | read + write |  |
| `stsh` | The Shadow Sync Sample Box | [`ShadowSyncSampleBox`](https://docs.rs/isobmff/latest/isobmff/sample_tables_extra/struct.ShadowSyncSampleBox.html) | accessors: `entries`, `flags`, `version` | ISO/IEC 14496-12:2026 §8.6.3.2 | read + write |  |
| `stss` | Sync Sample Box | [`SyncSampleBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.SyncSampleBox.html) | `version`, `flags`, `entries` | ISO/IEC 14496-12:2026 §8.6.2 | read + write |  |
| `stsz` | Sample Size Box | [`SampleSizeBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.SampleSizeBox.html) | `version`, `flags`, `sample_count`, accessors: `trailing` | ISO/IEC 14496-12:2026 §8.7.3 | read + write |  |
| `stts` | Time To Sample Box | [`TimeToSampleBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.TimeToSampleBox.html) | `version`, `flags` | ISO/IEC 14496-12:2026 §8.6.1.2 | read + write |  |
| `stz2` | Compact Sample Size Box | [`CompactSampleSizeBox`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.CompactSampleSizeBox.html) | `version`, `flags`, `sample_count` | §8.7.3.3.2 | read + write |  |
| `subs` | Sub-Sample Information Box | [`SubSampleInformationBox`](https://docs.rs/isobmff/latest/isobmff/sample_groups/struct.SubSampleInformationBox.html) | `version`, `flags`, `entries` | §8.7.7.2 | read + write |  |
| `tfra` | Track Fragment Random Access Box | [`TrackFragmentRandomAccessBox`](https://docs.rs/isobmff/latest/isobmff/timing/struct.TrackFragmentRandomAccessBox.html) | `version`, `flags`, accessors: `trailing` | ISO/IEC 14496-12:2026 §8.8.10.3 | read + write |  |
<!-- END GENERATED: mp4-boxes-sample-tables -->
