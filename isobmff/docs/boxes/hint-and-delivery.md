# Hint tracks, file delivery and streaming formats

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

RTP/MPEG-2 hint tracks, FLUTE file delivery, Smooth, PIFF and DVB file formats. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-hint-and-delivery (tools/gen-mp4-boxes-doc.py) -->
50 boxes.

| Code | Name, Rust type, typed fields, standard and clause, read/write |
|---|---|
| `dimm` | -<br>named in module `hint`; no type of its own |
| `dmax` | -<br>named in module `hint`; no type of its own |
| `dmed` | -<br>named in module `hint`; no type of its own |
| `drep` | -<br>named in module `hint`; no type of its own |
| `dsgd` | **dsgd, the DVB sample group description box (5.3.4.3)**<br>[`DvbSampleGroupDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbSampleGroupDescriptionBox.html) / [`IndexConfiguration`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.IndexConfiguration.html)<br>Fields: accessors: `default_length`, `entries`, `flags`, `index_configuration`, `trailing`, `version`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>read + write |
| `dstg` | **One loop entry of a dstg box**<br>[`DvbIndexRecord`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexRecord.html) / [`DvbSampleToGroupBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbSampleToGroupBox.html)<br>Fields: accessors: `element_payload`, `sample_count`, `sample_number`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>via parent |
| `extr` | **The extra data box**<br>[`ExtraDataBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ExtraDataBox.html)<br>Fields: accessors: `extra_data`, `fec_information`<br>ISO/IEC 14496-12:2026 §9.2.4.6<br>read + write |
| `fdpa` | **One FD packet**<br>[`FdPacketBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdPacketBox.html)<br>Fields: accessors: `constructors`, `header_extensions`, `header_template`<br>ISO/IEC 14496-12:2026 §9.2.4.2<br>read + write |
| `fdsa` | **One FD hint sample**<br>[`FdSample`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdSample.html)<br>Fields: accessors: `extra_data`, `packets`<br>ISO/IEC 14496-12:2026 §9.2.4.1<br>read + write |
| `feci` | **The FEC information box**<br>[`FecInformationBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FecInformationBox.html)<br>Fields: accessors: `encoding_symbol_id`, `fec_encoding_id`, `fec_instance_id`, `source_block_number`<br>ISO/IEC 14496-12:2026 §9.2.4.7<br>read + write |
| `fecr` | **One (item_ID, symbol_count) reservoir entry of fecr/fire (§8.12.4, …**<br>[`ReservoirEntry`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ReservoirEntry.html)<br>Fields: accessors: `item_id`, `symbol_count`<br>ISO/IEC 14496-12:2026 §8.12.4, §8.12.7<br>via parent |
| `fiin` | **The FD item information box**<br>[`FdItemInformationBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdItemInformationBox.html)<br>Fields: accessors: `flags`, `group_id_to_name`, `partition_entries`, `session_info`, `version`<br>ISO/IEC 14496-12:2026 §8.12.2<br>read + write |
| `fire` | **One (item_ID, symbol_count) reservoir entry of fecr/fire (§8.12.4, …**<br>[`ReservoirEntry`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ReservoirEntry.html)<br>Fields: accessors: `item_id`, `symbol_count`<br>ISO/IEC 14496-12:2026 §8.12.4, §8.12.7<br>via parent |
| `fpar` | **The file partition box**<br>[`FilePartitionBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FilePartitionBox.html)<br>Fields: accessors: `encoding_symbol_length`, `entries`, `fec_encoding_id`, `fec_instance_id`, `flags`, `item_id`, `max_number_of_encoding_symbols`, `max_source_block_length`, `packet_payload_size`, `reserved`, `scheme_specific_info`, `version`<br>ISO/IEC 14496-12:2026 §8.12.3<br>read + write |
| `gitn` | **The group ID to name box**<br>[`GroupIdToNameBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.GroupIdToNameBox.html)<br>Fields: accessors: `flags`, `names`, `version`<br>ISO/IEC 14496-12:2026 §8.12.6<br>read + write |
| `hinf` | **The Hint Statistics Box**<br>[`HintStatisticsBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintStatisticsBox.html)<br>Fields: accessors: `bytes_sent`, `children`, `largest_packet`, `packets_sent`<br>§9.1.5<br>read + write |
| `hnti` | **The Hint Information Box**<br>[`HintInformationBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintInformationBox.html)<br>Fields: accessors: `children`, `rtp`, `sdp`<br>§9.1.4<br>read + write |
| `istm` | **The initial sample time of a MPEG-2 TS hint track**<br>[`InitialSampleTimeBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.InitialSampleTimeBox.html)<br>Fields: accessors: `initial_sample_time`, `reserved`<br>§9.3.3.2<br>read + write |
| `maxr` | **Maximum data rate over a period**<br>[`MaxrBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.MaxrBox.html)<br>Fields: accessors: `bytes`, `period`, `trailing`<br>§9.1.5<br>read + write |
| `npck` | -<br>named in module `hint`; no type of its own |
| `nump` | -<br>named in module `hint`; no type of its own |
| `paen` | **A partition entry box**<br>[`PartitionEntryBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.PartitionEntryBox.html)<br>Fields: accessors: `fec_reservoir`, `file_partition`, `file_reservoir`<br>ISO/IEC 14496-12:2026 §8.12.2.2<br>read + write |
| `payt` | **The payload type used in RTP packets**<br>[`PaytBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.PaytBox.html)<br>Fields: accessors: `payload_id`, `rtpmap_string`, `trailing`<br>§9.1.5<br>read + write |
| `pmax` | -<br>named in module `hint`; no type of its own |
| `rcsr` | **The received CSRC list**<br>[`ReceivedCsrcBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedCsrcBox.html)<br>Fields: accessors: `csrc`<br>§9.4.1.4<br>read + write |
| `rssr` | **The SSRC of a received RTP stream**<br>[`ReceivedSsrcBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedSsrcBox.html)<br>Fields: accessors: `ssrc`<br>§9.4.1.2<br>read + write |
| `rtp` | **The movie-level RTP hint information box**<br>[`RtpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHintInformation.html)<br>Fields: accessors: `description_format`, `sdp_text`<br>§9.1.4.2<br>read + write |
| `rtpo` | **The RTP timestamp offset TLV**<br>[`RtpoOffsetBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpoOffsetBox.html)<br>Fields: accessors: `offset`<br>§9.1.3.2<br>read + write |
| `rtpx` | **A raw RTP header extension**<br>[`RtpHdrExtBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHdrExtBox.html)<br>Fields: accessors: `data`<br>§9.4.1.4<br>read + write |
| `sdp` | **The track-level SDP hint information box**<br>[`SdpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.SdpHintInformation.html)<br>Fields: accessors: `sdp_text`<br>§9.1.4.3<br>read + write |
| `segr` | **The FD session group box**<br>[`FdSessionGroupBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdSessionGroupBox.html)<br>Fields: accessors: `sessions`<br>ISO/IEC 14496-12:2026 §8.12.5<br>read + write |
| `snro` | -<br>named in module `hint`; no type of its own |
| `srmb` | **srmb, one System Renewability Message (5.4.6.3)**<br>[`SrmBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.SrmBox.html)<br>Fields: accessors: `cp_system_id`, `flags`, `message`, `version`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>read + write |
| `srmc` | **srmc, the System Renewability Message container (5.4.6.2), a …**<br>[`SrmContainerBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.SrmContainerBox.html)<br>Fields: accessors: `flags`, `messages`, `trailing`, `version`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>read + write |
| `sroc` | **The SRTP rollover counter box**<br>[`RolloverCounterBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RolloverCounterBox.html)<br>Fields: accessors: `rollover_counter`<br>§9.4.3.2.3<br>read + write |
| `srpp` | **The SRTP process box**<br>[`SrtpProcessBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.SrtpProcessBox.html)<br>Fields: accessors: `children`, `encryption_algorithm_rtcp`, `encryption_algorithm_rtp`, `flags`, `integrity_algorithm_rtcp`, `integrity_algorithm_rtp`, `scheme_information`, `scheme_type`, `version`<br>§9.1.2.2<br>read + write |
| `tims` | **The timescale of an RTP hint track**<br>[`TimescaleEntryBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TimescaleEntryBox.html)<br>Fields: accessors: `timescale`<br>§9.1.2<br>read + write |
| `tmax` | -<br>named in module `hint`; no type of its own |
| `tmin` | -<br>named in module `hint`; no type of its own |
| `tOD` | -<br>named in module `hint`; no type of its own |
| `totl` | -<br>named in module `hint`; no type of its own |
| `tPAT` | -<br>named in module `hint`; no type of its own |
| `tpay` | -<br>named in module `hint`; no type of its own |
| `tPMT` | -<br>named in module `hint`; no type of its own |
| `tpyl` | -<br>named in module `hint`; no type of its own |
| `trpy` | -<br>named in module `hint`; no type of its own |
| `tsro` | -<br>named in module `hint`; no type of its own |
| `tssy` | **RTP timestamp synchrony**<br>[`TimestampSynchronyBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TimestampSynchronyBox.html)<br>Fields: accessors: `reserved`, `timestamp_sync`<br>§9.4.1.2<br>read + write |
| `tsti` | **The sample-time derivation method for one PID**<br>[`TsTimingBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TsTimingBox.html)<br>Fields: accessors: `pid`, `reserved`, `timing_derivation_method`<br>§9.3.3.2<br>read + write |
| `wmpi` | **WMPaceInfo / WMPaceInfoBox (ETSI TS 104 002 clause 5.5.3.4)**<br>[`WMPaceInfoBox`](https://docs.rs/isobmff/latest/isobmff/watermark/struct.WMPaceInfoBox.html)<br>Fields: accessors: `emulation_1`, `emulation_2`, `firstpart`, `lastpart`, `position`, `reserved`, `variant`, `version`<br>ETSI TS 104 002 clause 5.5.3.4 (no clause cited)<br>read + write; typed from the specification only, no real file |
<!-- END GENERATED: mp4-boxes-hint-and-delivery -->
