# Movie fragments and event messages

Boxes of fragmented files, segment indexes and in-band events. Generated: see the [index](../MP4-BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-fragments (tools/gen-mp4-boxes-doc.py) -->
8 boxes.

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `emsg` | A parsed/owned MPEG-DASH Event Message Box | [`EmsgBox`](https://docs.rs/isobmff/latest/isobmff/emsg/struct.EmsgBox.html) / [`EmsgVersion`](https://docs.rs/isobmff/latest/isobmff/?search=EmsgVersion) | `flags`, `scheme_id_uri`, `presentation_time`, `event_duration`, `id`, `message_data` (bytes), accessors: `is_repetition`, `is_scte35`, `is_update`, `raw_timescale`, `version` | DASH-IF IOP Part 10 §6.1 | read + write | bytes kept: `message_data` |
| `mfhd` | Movie Fragment Header Box | [`MovieFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.MovieFragmentHeaderBox.html) | `version`, `flags`, `sequence_number` | ISO/IEC 14496-12:2026 §8.8.5 | read + write |  |
| `moof` | Movie Fragment Box | [`MovieFragmentBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.MovieFragmentBox.html) | `mfhd`, `order`, accessors: `child_order_for_rewrite` | ISO/IEC 14496-12:2026 §8.8.2 | read + write |  |
| `rsot` | The Redundant Sample Original Timing Box | [`RedundantSampleOriginalTimingBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.RedundantSampleOriginalTimingBox.html) | accessors: `elapsed_duration`, `flags`, `original_duration` | ISO/IEC 14496-12:2026 §8.8.18 | read + write |  |
| `tfdt` | Track Fragment Base Media Decode Time Box | [`TrackFragmentBaseMediaDecodeTimeBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBaseMediaDecodeTimeBox.html) | accessors: `base_media_decode_time`, `version` | ISO/IEC 14496-12:2026 §8.8.12 | read + write |  |
| `tfhd` | Track Fragment Header Box | [`TrackFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentHeaderBox.html) | `version`, `flags`, `base_data_offset`, `sample_description_index`, `default_sample_duration`, `default_sample_size`, `default_sample_flags`, accessors: `effective_flags`, `trailing` | ISO/IEC 14496-12:2026 §8.8.7 | read + write |  |
| `traf` | Track Fragment Box | [`TrackFragmentBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBox.html) | `tfhd`, `tfdt`, accessors: `tfrf`, `tfxd` | ISO/IEC 14496-12:2026 §8.8.3 | read + write |  |
| `trun` | Track Fragment Run Box | [`TrackFragmentRunBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentRunBox.html) | `version`, `tr_flags`, `data_offset`, `first_sample_flags`, accessors: `effective_flags`, `trailing` | ISO/IEC 14496-12:2026 §8.8.8 | read + write |  |
<!-- END GENERATED: mp4-boxes-fragments -->
