# Movie fragments and event messages

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

Boxes of fragmented files, segment indexes and in-band events. Generated: see the [index][index].
<!-- BEGIN GENERATED: mp4-boxes-fragments (tools/gen-mp4-boxes-doc.py) -->
8 boxes.

| Code | What it is, standard | Fields |
|---|---|---|
| `emsg` | **MPEG-DASH Event Message Box**<br>[`EmsgBox`](https://docs.rs/isobmff/latest/isobmff/emsg/struct.EmsgBox.html) / [`EmsgVersion`](https://docs.rs/isobmff/latest/isobmff/emsg/enum.EmsgVersion.html)<br>read + write · bytes kept: `message_data`<br><sub>ISO/IEC 23009-1:2026 §5.10.3.3<br>also DASH-IF IOP Part 10 §6.1</sub> | `flags`: `u32`<br>`scheme_id_uri`: `&'a str`<br>`value`: `&'a str`<br>`timescale`: `Option<Timescale>`<br>`presentation_time`: [`PresentationTime`](https://docs.rs/isobmff/latest/isobmff/emsg/enum.PresentationTime.html)<br>`event_duration`: `u32`<br>`id`: `u32`<br>`message_data`: `&'a [u8]` |
| `mfhd` | **Movie Fragment Header Box**<br>[`MovieFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.MovieFragmentHeaderBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.5<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `version`: `u8`<br>`flags`: `u32`<br>`sequence_number`: `u32` |
| `moof` | **Movie Fragment Box**<br>[`MovieFragmentBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.MovieFragmentBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.2<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `mfhd`: [`MovieFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.MovieFragmentHeaderBox.html)<br>`traf`: `Vec<`[`TrackFragmentBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBox.html)`>`<br><sub>round trip: `order`: `Vec<`[`MoofChild`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/enum.MoofChild.html)`>`</sub> |
| `rsot` | **Redundant Sample Original Timing Box**<br>[`RedundantSampleOriginalTimingBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.RedundantSampleOriginalTimingBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.</sub> | `elapsed_duration()`: `Option<u32>`<br>`flags()`: `u32`<br>`original_duration()`: `Option<u32>` |
| `tfdt` | **Track Fragment Base Media Decode Time Box**<br>[`TrackFragmentBaseMediaDecodeTimeBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBaseMediaDecodeTimeBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.12<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `base_media_decode_time()`: `u64`<br>`version()`: `u8` |
| `tfhd` | **Track Fragment Header Box**<br>[`TrackFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentHeaderBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.7<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `version`: `u8`<br>`flags`: `u32`<br>`track_id`: `TrackId`<br>`base_data_offset`: `Option<u64>`<br>`sample_description_index`: `Option<u32>`<br>`default_sample_duration`: `Option<u32>`<br>`default_sample_size`: `Option<u32>`<br>`default_sample_flags`: `Option<u32>`<br>`effective_flags()`: `u32`<br>`trailing()`: `&[u8]` |
| `traf` | **Track Fragment Box**<br>[`TrackFragmentBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.3<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `tfhd`: [`TrackFragmentHeaderBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentHeaderBox.html)<br>`tfdt`:<br>&emsp;`Option<`[`TrackFragmentBaseMediaDecodeTimeBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentBaseMediaDecodeTimeBox.html)`>`<br>`trun`: `Vec<`[`TrackFragmentRunBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentRunBox.html)`>`<br>`rsot`:<br>&emsp;`Option<`[`RedundantSampleOriginalTimingBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.RedundantSampleOriginalTimingBox.html)`>`<br><sub>round trip: `order`: `Vec<`[`TrafChild`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/enum.TrafChild.html)`>`</sub> |
| `trun` | **Track Fragment Run Box**<br>[`TrackFragmentRunBox`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrackFragmentRunBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.8.8<br>also ISO/IEC 14496-12:2026 §8.8.</sub> | `version`: `u8`<br>`tr_flags`: `u32`<br>`data_offset`: `Option<i32>`<br>`first_sample_flags`: `Option<u32>`<br>`samples`: `Vec<`[`TrunSample`](https://docs.rs/isobmff/latest/isobmff/movie_fragment/struct.TrunSample.html)`>`<br>`effective_flags()`: `u32`<br>`trailing()`: `&[u8]` |
<!-- END GENERATED: mp4-boxes-fragments -->

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
