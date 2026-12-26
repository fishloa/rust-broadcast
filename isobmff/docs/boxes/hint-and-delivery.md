# Hint tracks, file delivery and streaming formats

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

RTP/MPEG-2 hint tracks, FLUTE file delivery, Smooth, PIFF and DVB file formats. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-hint-and-delivery (tools/gen-mp4-boxes-doc.py) -->
50 boxes.

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `dimm` | - | - | - | - | - | named in module `hint`; no type of its own |
| `dmax` | - | - | - | - | - | named in module `hint`; no type of its own |
| `dmed` | - | - | - | - | - | named in module `hint`; no type of its own |
| `drep` | - | - | - | - | - | named in module `hint`; no type of its own |
| `dsgd` | dsgd, the DVB sample group description box (5.3.4.3) | [`DvbSampleGroupDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbSampleGroupDescriptionBox.html) / [`IndexConfiguration`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.IndexConfiguration.html) | accessors: `default_length`, `entries`, `flags`, `index_configuration`, `trailing`, `version` | ETSI TS 102 833 V1.2.1 (no clause cited) | read + write |  |
| `dstg` | One loop entry of a dstg box | [`DvbIndexRecord`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexRecord.html) / [`DvbSampleToGroupBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbSampleToGroupBox.html) | accessors: `element_payload`, `sample_count`, `sample_number` | ETSI TS 102 833 V1.2.1 (no clause cited) | via parent |  |
| `extr` | The extra data box | [`ExtraDataBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ExtraDataBox.html) | accessors: `extra_data`, `fec_information` | ISO/IEC 14496-12:2026 §9.2.4.6 | read + write |  |
| `fdpa` | One FD packet | [`FdPacketBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdPacketBox.html) | accessors: `constructors`, `header_extensions`, `header_template` | ISO/IEC 14496-12:2026 §9.2.4.2 | read + write |  |
| `fdsa` | One FD hint sample | [`FdSample`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdSample.html) | accessors: `extra_data`, `packets` | ISO/IEC 14496-12:2026 §9.2.4.1 | read + write |  |
| `feci` | The FEC information box | [`FecInformationBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FecInformationBox.html) | accessors: `encoding_symbol_id`, `fec_encoding_id`, `fec_instance_id`, `source_block_number` | ISO/IEC 14496-12:2026 §9.2.4.7 | read + write |  |
| `fecr` | One (item_ID, symbol_count) reservoir entry of fecr/fire (§8.12.4, … | [`ReservoirEntry`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ReservoirEntry.html) | accessors: `item_id`, `symbol_count` | ISO/IEC 14496-12:2026 §8.12.4, §8.12.7 | via parent |  |
| `fiin` | The FD item information box | [`FdItemInformationBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdItemInformationBox.html) | accessors: `flags`, `group_id_to_name`, `partition_entries`, `session_info`, `version` | ISO/IEC 14496-12:2026 §8.12.2 | read + write |  |
| `fire` | One (item_ID, symbol_count) reservoir entry of fecr/fire (§8.12.4, … | [`ReservoirEntry`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.ReservoirEntry.html) | accessors: `item_id`, `symbol_count` | ISO/IEC 14496-12:2026 §8.12.4, §8.12.7 | via parent |  |
| `fpar` | The file partition box | [`FilePartitionBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FilePartitionBox.html) | accessors: `encoding_symbol_length`, `entries`, `fec_encoding_id`, `fec_instance_id`, `flags`, `item_id`, `max_number_of_encoding_symbols`, `max_source_block_length`, `packet_payload_size`, `reserved`, `scheme_specific_info`, `version` | ISO/IEC 14496-12:2026 §8.12.3 | read + write |  |
| `gitn` | The group ID to name box | [`GroupIdToNameBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.GroupIdToNameBox.html) | accessors: `flags`, `names`, `version` | ISO/IEC 14496-12:2026 §8.12.6 | read + write |  |
| `hinf` | The Hint Statistics Box | [`HintStatisticsBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintStatisticsBox.html) | accessors: `bytes_sent`, `children`, `largest_packet`, `packets_sent` | §9.1.5 | read + write |  |
| `hnti` | The Hint Information Box | [`HintInformationBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintInformationBox.html) | accessors: `children`, `rtp`, `sdp` | §9.1.4 | read + write |  |
| `istm` | The initial sample time of a MPEG-2 TS hint track | [`InitialSampleTimeBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.InitialSampleTimeBox.html) | accessors: `initial_sample_time`, `reserved` | §9.3.3.2 | read + write |  |
| `maxr` | Maximum data rate over a period | [`MaxrBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.MaxrBox.html) | accessors: `bytes`, `period`, `trailing` | §9.1.5 | read + write |  |
| `npck` | - | - | - | - | - | named in module `hint`; no type of its own |
| `nump` | - | - | - | - | - | named in module `hint`; no type of its own |
| `paen` | A partition entry box | [`PartitionEntryBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.PartitionEntryBox.html) | accessors: `fec_reservoir`, `file_partition`, `file_reservoir` | ISO/IEC 14496-12:2026 §8.12.2.2 | read + write |  |
| `payt` | The payload type used in RTP packets | [`PaytBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.PaytBox.html) | accessors: `payload_id`, `rtpmap_string`, `trailing` | §9.1.5 | read + write |  |
| `pmax` | - | - | - | - | - | named in module `hint`; no type of its own |
| `rcsr` | The received CSRC list | [`ReceivedCsrcBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedCsrcBox.html) | accessors: `csrc` | §9.4.1.4 | read + write |  |
| `rssr` | The SSRC of a received RTP stream | [`ReceivedSsrcBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedSsrcBox.html) | accessors: `ssrc` | §9.4.1.2 | read + write |  |
| `rtp` | The movie-level RTP hint information box | [`RtpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHintInformation.html) | accessors: `description_format`, `sdp_text` | §9.1.4.2 | read + write |  |
| `rtpo` | The RTP timestamp offset TLV | [`RtpoOffsetBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpoOffsetBox.html) | accessors: `offset` | §9.1.3.2 | read + write |  |
| `rtpx` | A raw RTP header extension | [`RtpHdrExtBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHdrExtBox.html) | accessors: `data` | §9.4.1.4 | read + write |  |
| `sdp` | The track-level SDP hint information box | [`SdpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.SdpHintInformation.html) | accessors: `sdp_text` | §9.1.4.3 | read + write |  |
| `segr` | The FD session group box | [`FdSessionGroupBox`](https://docs.rs/isobmff/latest/isobmff/file_delivery/struct.FdSessionGroupBox.html) | accessors: `sessions` | ISO/IEC 14496-12:2026 §8.12.5 | read + write |  |
| `snro` | - | - | - | - | - | named in module `hint`; no type of its own |
| `srmb` | srmb, one System Renewability Message (5.4.6.3) | [`SrmBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.SrmBox.html) | accessors: `cp_system_id`, `flags`, `message`, `version` | ETSI TS 102 833 V1.2.1 (no clause cited) | read + write |  |
| `srmc` | srmc, the System Renewability Message container (5.4.6.2), a … | [`SrmContainerBox`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.SrmContainerBox.html) | accessors: `flags`, `messages`, `trailing`, `version` | ETSI TS 102 833 V1.2.1 (no clause cited) | read + write |  |
| `sroc` | The SRTP rollover counter box | [`RolloverCounterBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RolloverCounterBox.html) | accessors: `rollover_counter` | §9.4.3.2.3 | read + write |  |
| `srpp` | The SRTP process box | [`SrtpProcessBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.SrtpProcessBox.html) | accessors: `children`, `encryption_algorithm_rtcp`, `encryption_algorithm_rtp`, `flags`, `integrity_algorithm_rtcp`, `integrity_algorithm_rtp`, `scheme_information`, `scheme_type`, `version` | §9.1.2.2 | read + write |  |
| `tims` | The timescale of an RTP hint track | [`TimescaleEntryBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TimescaleEntryBox.html) | accessors: `timescale` | §9.1.2 | read + write |  |
| `tmax` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tmin` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tOD` | - | - | - | - | - | named in module `hint`; no type of its own |
| `totl` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tPAT` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tpay` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tPMT` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tpyl` | - | - | - | - | - | named in module `hint`; no type of its own |
| `trpy` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tsro` | - | - | - | - | - | named in module `hint`; no type of its own |
| `tssy` | RTP timestamp synchrony | [`TimestampSynchronyBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TimestampSynchronyBox.html) | accessors: `reserved`, `timestamp_sync` | §9.4.1.2 | read + write |  |
| `tsti` | The sample-time derivation method for one PID | [`TsTimingBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.TsTimingBox.html) | accessors: `pid`, `reserved`, `timing_derivation_method` | §9.3.3.2 | read + write |  |
| `wmpi` | WMPaceInfo / WMPaceInfoBox (ETSI TS 104 002 clause 5.5.3.4) | [`WMPaceInfoBox`](https://docs.rs/isobmff/latest/isobmff/watermark/struct.WMPaceInfoBox.html) | accessors: `emulation_1`, `emulation_2`, `firstpart`, `lastpart`, `position`, `reserved`, `variant`, `version` | ETSI TS 104 002 clause 5.5.3.4 (no clause cited) | read + write | typed from the specification only, no real file |
<!-- END GENERATED: mp4-boxes-hint-and-delivery -->
