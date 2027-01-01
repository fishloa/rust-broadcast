# Changelog

All notable changes to `dvb-ci` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/); this crate adheres to semantic
versioning.

## [Unreleased]

## [0.16.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

## [0.16.0] - 2026-12-08

### Changed
- Now depends on `mpeg-ts` 0.12 (was 0.11), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.15.1] - 2026-12-05

### Changed

- Technically breaking: `ResourceId` keeps its four octets private: build it with `new` and read it with `get`. `SbValue` keeps its raw octet private: build it with `from_byte` and read it with `get` (#4800).

## [0.15.0] - 2026-12-04
### Breaking

- `ConnectionState::Reserved`, `CaEnable::Rfu` and both `ActivationState::Reserved` (`ci_ext::status_query`, `ci_ext::power_manager`) carry a `broadcast_core::reserved::FieldValue` (2, 7, 3 and 4 bits) instead of a `u8`: an out-of-range value is refused when the arm is built and `to_u8` no longer masks one into a different value. Build the arm with `from_u8` (#4632).
- `traits::ApduDef` is sealed: it is dispatch plumbing implemented by this crate's own APDU objects only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The `reserved` module (a re-export of `broadcast_core::reserved`) and `objects::ca_pmt::CA_DESCRIPTOR_TAG` (a re-export of `dvb_si::descriptors::ca::TAG`) are deleted: import them from their owners.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- Public constants for the reserved-bit widths that appear in the public `reserved*` fields of the APDU objects (`ReservedOnes<…>` / `ReservedZero<…>`), and for the `start_time` / `duration` array lengths of `EitEvent`, so a caller can name the types it sees instead of restating a bare literal.

### Changed

- the `ca_pmt` builder reads `CA_system_id` through `dvb_si::descriptors::ca::CaDescriptor`, and `CA_DESCRIPTOR_TAG` re-exports its tag; a `CA_descriptor` body shorter than `CA_system_id` plus `CA_PID` is no longer kept (#4400).
- `ConnectionDescriptor` and `Text` parse a nested component through `broadcast_core::ParsePrefix::parse_prefix` (was the crate-internal `parse_component`).

### Fixed

- `SceneEndMark`, `SceneDoneMessage`, `SceneControl` (`scene_tag`), `ComponentType` (`stream_content`) and `ActivationStatus` (`reserved`) refuse an over-range value with `InvalidObject` instead of masking it to a different, valid-looking one (#4624).

## [0.14.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-si` 15 -> 16, `mpeg-ts` 0.9 -> 0.10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `dvb-si` sections it takes are the 16 ones.

### Tests
- Pin the EN 50221 and TS 101 699/TS 103 205 APDU labels, serialize-length returns, 12-bit length fields, 255/4095 ceilings and truncation boundaries against cargo-mutants survivors (audit 23).

## [0.13.0] - 2026-11-15
### Changed
- `reserved::Reserved`/`ReservedOnes`/`ReservedZero` now live in `broadcast_common::reserved`; `dvb_ci::reserved` re-exports them, so this crate's own paths are unchanged (#2738).
- BREAKING: `ci_plus::low_speed_comms_v4::IpConfig` is `#[non_exhaustive]`; build it with `IpConfig::new(ip_address, network_mask, default_gateway)` plus `with_dhcp_server(..)` / `with_dns_servers(..)` (both default to the Table 79 "absent" encoding) instead of a struct literal (#2736).
- BREAKING: `CaPmtBuilder::to_bytes` is now fallible (`Result<Vec<u8>>`); the panicking twin is removed; callers use the fallible one (#2659).

## [0.12.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-si` 13 -> 14, `mpeg-ts` 0.7 -> 0.8.

## [0.11.0] - 2026-11-07
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `is_minimal`, `retain_caids`.
- BREAKING: `ci_plus::ca_support::MsCaPmtStream` and `MsCaPmtReplyStream`: the multi-stream `MsCaPmt` and `MsCaPmtReply` now hold `objects::ca_pmt::CaPmtStream` and `objects::ca_pmt_reply::CaPmtReplyStream` (identical fields).
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).
### Changed
- The DSM-CC download message header parse and write are one function pair for the transaction-id and `DownloadId` messages (c6 F8).
- The seven fixed-length SPDUs parse through one `parse_spdu_fixed`; a wrong value length now reports `value length is fixed by the object definition` (c4 M2).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `LengthMismatch` now wrap `broadcast_common::error` types (tuple variants; `LengthMismatch` message is now "length mismatch for <what>: declared N, actual M"). Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-si` 12 -> 13, `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.10.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the cluster standard: what it does / does not, standards table (EN 50221, TS 101 699 V1.1.1, TS 103 205 V1.4.1), feature table, compiling quick start.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-si` 11 -> 12, `mpeg-ts` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (BREAKING)

- **BREAKING (adversarial review `review/ci-cam-crypto`): parse -> serialize is
  byte-exact for every object, or the parse is an error.** The r10-O-1 "reject
  trailing bytes" pass had missed fixed-layout APDUs and every variable-layout
  object silently dropped whatever followed its last counted field, so the
  byte-exact claim above was not true for them. Now (a) every fixed or
  count-delimited layout rejects a longer `length_field`
  (`Error::InvalidObject`, "trailing bytes after the fixed body"): `menu_answ`,
  `keypress`, `keypad_control` (commands without a `key_code` list),
  `display_message`, `scene_end_mark`, `scene_done_message`, `scene_control`,
  `display_reply`, `clear_replace`, `application_info` (EN 50221 Table 21 and TS
  101 699 §5 define nothing after `menu_string`, so there is no later-version
  extension to preserve), `open_session_request` (`length_field` = 4), the CI
  extension / CI+ objects (`RequestStart`, `cp_query`, `ServiceListChanged`,
  `ServiceListVersionAck`, `ServiceListAck`, `ServiceDescReq/Ack`, `GetServiceReq`,
  every `StatusItem` object, `EITSectionAck`, `FileSystemOffer`, `CICAM_player_*`
  requests, `comms_IP_config_reply`, `PID_select_req/reply`, `sd_info_reply`,
  `sd_start`, `sd_update`, `tune_ip_req`, `tuner_status_reply`); (b) reserved and
  unused bits a peer sent are kept in typed fields and written back instead of
  being cleared or rewritten to `1`: new public `reserved` fields (type
  `reserved::Reserved<BITS, ONES>`, aliases `ReservedOnes` / `ReservedZero`,
  default = the spec fill, never part of serde output) on `CaPmt`
  (`reserved_version`, `reserved_program_info`), `CaPmtStream`, `CaPmtReply*`,
  `MsCaPmt*`, `Replace`, `Enq`, `SceneEndMark`, `SceneDoneMessage`,
  `SceneControl`, `PixelDepth`, `FileAck`, `ActivationStateChangeRequest`,
  `ModuleIdSend`, `ModuleIdCommand`, `ServiceDescAck`, `GetServiceAck`,
  `EitSectionReq/Ack`, `CcPinReply`, `CommsInfoReply`, `CommsIpConfigReply`,
  `PlayerStartReq`, `PlayerStatusError`, `PlayerAssetEnd`, `ComponentType`,
  `PidSelectRequest/Entry/Reply`, `SampleTrack`, `SdStart`, `SdUpdate`,
  `TuneTripletReq`, `TuneLcnReq`, `TuneIpReq`, `TunerStatusDsd` (a hand-built
  struct literal must now name them: `Default::default()` is the spec value).
  Guard: `roundtrip_property` drives every dispatch enum (`AnyApdu`, the 18
  resource enums, the two hand-written dispatchers in both host-control modes)
  and the SPDUs with 40 000 pseudo-random bodies per tag; any accepted input
  that does not re-serialize byte-for-byte fails the build.
- **BREAKING:** `length::encode_with` (and so every `try_to_bytes`) rejects a
  `LengthForm::Long` whose octet count is the *minimal* one for the value (`81 80`
  for 128, `82 01 00` for 256): the bytes equal `LengthForm::Minimal`, so `parse`
  can only return `Minimal` and `serialize -> parse` changed the value. Parsed
  objects never carry such a form; non-minimal real-data forms (`82 00 09`,
  `83 00 00 09`, ...) still round-trip.

- **BREAKING (r10-W-4, #1091): `length_field` coding is preserved.** A CAM may code a length in a longer form than necessary (`82 00 09` for the value 9, captured raw on hardware, dvb-ci-runtime #337); parse accepted these but every object re-serialized the minimal form, changing real traffic bytes. New typed `length::LengthForm` (`Minimal` = default, `Long { octets }` for a non-minimal long form), captured by `parse` and re-emitted by `serialize`, so parse -> serialize is byte-exact. Every APDU object (the EN 50221, CI-extension and CI Plus structs, `AnyApdu::Unknown`), every SPDU (`OpenSessionRequest`, `OpenSessionResponse`, `CreateSession`, `CreateSessionResponse`, `CloseSessionRequest`, `CloseSessionResponse`, `SessionNumber`) and every TPDU object (`TcObject`, `NewTc`, `TcError`, `CommandTpdu`, `ResponseTpdu` plus its `status_length_form`) gains a `length_form: LengthForm` field (not serialized by serde); the header-only objects (`ApplicationInfoEnq`, `EnterMenu`, `ProfileEnq`, ...) are no longer unit structs (use `Default::default()` / `new`-style `{ length_form: Default::default() }`). `AnyApdu::Unknown` gains `length_form`. `length::decode_form`, `encode_with` and `encoded_len_with` are the codec entry points; `decode` accepts up to 4 length octets (value still capped at 0xFFFF); the indefinite form, more than 4 octets, a value above 0xFFFF and a truncated field are still rejected. New `SessionNumber::header_len()`: the APDU body of a `session_number` SPDU starts at that offset (`HEADER_LEN` is only the minimal-form length). Pinned per form (`81 NN`, `82 00 NN`, `83 00 00 NN`, `84 00 00 00 NN`) over every APDU, SPDU and TPDU, and the #337 capture round-trips byte-exactly. Not verified against real CAM hardware beyond that capture.

- **BREAKING (#1159, typed PIDs):** every 13-bit PID field is `mpeg_ts::pid::Pid` instead of `u16`: `CaPmtStream::elementary_pid`, `CaPmtReplyStream::elementary_pid`, `Replace::{replaced_pid,replacement_pid}`, the CI+ `MsCaPmt*`/`PidSelect*`/`SampleTrack::track_pid`/`CommsInfoReply::input_delivery_pid` fields and `multistream::NULL_PID`. The serialize-time "PID exceeds 13-bit range" checks are gone (unrepresentable); the former `oversized_*_rejected` tests now assert `Pid::try_new` refuses the value. New dependency: `mpeg-ts`.

## [0.9.1] - 2026-10-13
### Documentation

- `CaPmtBuilt::to_bytes` documents its panic; `try_to_bytes` is the fallible form.

## [0.9.0] - 2026-10-05
### Added
- `TcObject::is_tc_tag`, and an associated `TAGS: &[ApduTag]` list on each of
  the 18 resource-scoped `*Apdu` dispatch enums (generated by the new internal
  `declare_resource_apdus!`, which also rejects a tag declared twice at
  compile time) (audit r10-O-4, #1091).
- `builder::CaPmtBuilt::try_to_bytes`: the fallible counterpart of
  `to_bytes`, returning `Error::InvalidObject` when a filtered descriptor
  loop has no valid `ca_pmt` encoding (e.g. a corrupt source PMT whose
  projected `program_info_length` exceeds its 12-bit field), so a host
  forwarding a CAM-supplied PMT can reject such a `ca_pmt` as a value it
  can act on instead of panicking.

### Changed (breaking)
- `tpdu::tc_object_bytes` now returns `Result<Vec<u8>>` (it panicked through
  `to_bytes` for a `TcObject` with a non-connection tag), and `TcObject`
  `parse`/`serialize` now reject any `tpdu_tag` other than the five
  single-`t_c_id` connection objects (Create/C_T_C_Reply/Delete/D_T_C_Reply/
  Request) instead of accepting and re-emitting any byte (audit r10-O-3,
  T15; #1091).
- `ci_plus::low_speed_comms_v4::LscV4Apdu` now dispatches all four LSC v4
  APDUs, including `comms_IP_config_reply`, and is no longer `Copy`;
  `LscV4ReplyApdu` and `parse_ip_config_reply` are removed (use
  `LscV4Apdu::parse`/`CommsIpConfigReply::parse`). The old doc claimed an
  `Ok(None)` the code never returned (audit r10-O-7, #1091).
- `ci_ext::status_query::ActivationStatus::activation_state` is now
  `ActivationState`, not `Option<ActivationState>`, the struct gains
  `reserved` (the 4 reserved bits `[7:4]`, so all 256 byte values round-trip)
  and no longer derives `Default`: `parse` always produced `Some`, so a serialized `None`
  could not round-trip (audit r10-O-8, #1091).
- `ci_plus::content_control::SacMessage::to_bytes` is removed (it panicked for
  a hand-built value with a >64 KiB datatype); use `try_to_bytes` (audit
  r10-W-14, T15; #1091).
- A fixed-layout APDU whose `length_field` declares bytes past its fixed body
  is now rejected with `Error::InvalidObject` ("trailing bytes after the fixed
  body") instead of the extra bytes being silently dropped, which broke the
  parse -> serialize round trip (audit r10-O-1, #1091). The EN 50221 / CI+ /
  TS 101 699 length_field covers exactly the listed fields in every one of
  these tables (`private/specs-verified/dvb/dvb-ci/en_50221/`, `private/specs-verified/dvb/dvb-ci/ci_plus/`, `private/specs-verified/dvb/dvb-ci/ts_103_205/`), so no
  trailing data is allowed or carried. The strict parsers are exactly:
  `host_control::{Tune, Replace}`, `low_speed_comms::{CommsReply, CommsCmd
  (connect, set_params, get_next_buffer and every parameterless command)}`,
  `mmi_close::CloseMmi`, `mmi_display::{DisplayControl, DownloadReply}`,
  `mmi_high::Answ` (cancel), `resource_manager_v2::{ModuleIdSend,
  ModuleIdCommand}`, `application_mmi::RequestStartAck`,
  `copy_protection::CpReply`, `event_manager::{EventRequestAck,
  EventNotification}`, `power_manager::{ActivationStateChangeRequest,
  ActivationStateChangeAck}`, `service_gateway::GetServiceAck`,
  `broadcast_service_gateway::EitSectionReq`, `stream_input::{ScanAck,
  TuneTSAck}`, `sample_decryption::{SdStartReply, SdUpdateReply}`,
  `multistream::CicamMultistreamCapability`, `cicam_player::{PlayerVerifyReply,
  PlayerStartReply, PlayerStatusError, PlayerInfoReply, PlayerAssetEnd,
  PlayerUpdateReply, PlayerCapabilitiesReply, PlayerControlReq}`,
  `low_speed_comms_v4::CommsInfoReply`, `file_retrieval::FileSystemAck`,
  `content_control::{CcPinReply, CcPinEvent}`, `multistream_host_control::
  {TuneTripletReq, TuneLcnReq}`. Every one is pinned by one table-driven test
  (`strict_tests`). Variable-length bodies (lists, text, opaque blobs) are
  unchanged. A CAM that pads these APDUs will now be refused (and
  `dvb-ci-runtime` reports it as `Notification::Error`); not verified against
  real hardware.
- `objects::mmi_display::DisplayReply`'s `pixel_depth` reserved bits are written
  as `1`s (was `00`) (audit r10-O-2, #1091).
- `ci_ext::{copy_protection, software_download}` reject a `CopyProtectionID` /
  `BinaryId.specifier` over 24 bits instead of dropping the top byte, and
  `ci_plus::multistream_host_control` rejects a `logical_channel_number` over
  14 bits and a `background_tune = true` in `BaseV3` `TuneIpReq` instead of
  masking/dropping them (audit r10-O-8, #1091).
- `ci_plus::cicam_player::ControlCommand::Reserved(0x01 | 0x02)` no longer
  serializes a parameterless SetPosition/SetSpeed byte, and a reserved command
  that arrives with a payload is rejected rather than truncated (audit
  r10-O-8, #1091).
- Serializers now return an error, instead of silently truncating, when a
  length, count or PID does not fit its wire field (#1129).

### Fixed
- `Debug` no longer prints secret bytes (audit #1142): `SacDatatype` redacts the
  value of the PIN, licence and every unnamed (key-exchange) datatype,
  `CcPinEvent` its `private_data`, `DrmMetadataRecord` its `drm_metadata` blob,
  and `Answ` the typed answer text (a blind enquiry's PIN); only the length is
  shown. The fields themselves, and `serde` output, are unchanged.
- `ci_plus::cicam_player::PlayerCapabilitiesReply::parse` sized its `Vec` from
  the untrusted 16-bit entry count before checking the body (a 6-byte APDU
  allocated 128 KiB); it is now bounded by the bytes present, pinned by a
  counting-allocator test (audit r10-O-6, #1091).
- `ci_ext::application_info_v2` and `ci_ext::resource_manager_v2` delegate to
  the EN 50221 `objects::application_info`/`resource_manager` implementations
  they were byte-for-byte copies of (audit r10-O-5, #1091); the duplicated
  local `empty_object!`/`opaque_object!`/`opaque_dsmcc_object!` macros are one
  shared pair (audit r10-O-4).
- `objects::date_time` and `ci_plus::uri` no longer contain an `unwrap`/
  `unreachable!` on wire input (#1091).
- `objects::ca_pmt::CaPmt::serialize_into` no longer silently truncates
  `version_number` (5-bit), `program_info_length`/`ES_info_length` (12-bit) or
  `elementary_pid` (13-bit); each is now rejected with `Error::InvalidObject`
  when out of range — the host→CAM direction the earlier `#972` PID fix
  (`ca_pmt_reply`/`replace`) missed (#1091, #1129).
- `objects::ca_pmt_reply::CaPmtReply::serialize_into` no longer silently
  truncates `version_number` (5-bit) (#1091, #1129).
- `objects::mmi_display::DisplayReply`'s graphics-characteristics serializer no
  longer silently truncates `aspect_ratio_information` (4-bit),
  `graphics_relation_to_video` (3-bit), `display_bytes` (12-bit),
  `number_pixel_depths` (4-bit, derived from the pixel-depth entry count), or a
  pixel-depth entry's `display_depth`/`pixels_per_byte` (3-bit each) (#1091,
  #1129).
- `ci_plus::ca_support` (the CI Plus multi-stream `ca_pmt`/`ca_pmt_reply`
  variant) inherited the `ca_pmt`/`ca_pmt_reply` length-truncation bugs from a
  verbatim copy of their helpers, and had not received the `#972` PID fix
  applied to its EN 50221 siblings. The four shared helpers
  (`info_block_len`/`parse_cmd_and_descriptors`/`write_info_block` in
  `objects::ca_pmt`, `encode_enable_byte` in `objects::ca_pmt_reply`) are now
  `pub(crate)` and reused by `ci_plus::ca_support` instead of duplicated, and
  `MsCaPmt`/`MsCaPmtReply::serialize_into` now range-check `PMT_PID`,
  `version_number`, `program_info_length`/`ES_info_length` and
  `elementary_pid` (#1091, #1129).
- `ci_plus::multistream::{PidSelectReq, PidSelectReply}::serialize_into` no
  longer silently truncate `num_PID` (8-bit) or a PID entry (13-bit) (#1091,
  #1129).
- `ci_plus::sample_decryption`'s `SdInfoReply`, `SdStart`/`SdUpdate` payload
  (`SamplePayload`) and `DrmMetadataRecord` no longer silently truncate
  `number_of_DRM_system_ids`/`number_of_DRM_UUIDs` (8-bit),
  `number_of_metadata_records`/`number_of_Sample_Tracks` (8-bit), `track_PID`
  (13-bit), or `drm_metadata_length` (16-bit) (#1091, #1129).
- `ci_plus::multistream_host_control`'s `TuneIpReq`/`TunerStatusReply` no
  longer silently truncate `service_location_length` (12-bit) or `num_dsd`
  (7-bit) (#1091, #1129).
- `ci_plus::low_speed_comms_v4`'s `CommsInfoReply`/`CommsIpConfigReply` no
  longer silently truncate `inputDeliveryPID` (13-bit) or `num_DNS_servers`
  (8-bit) (#1091, #1129).
- `ci_plus::file_retrieval::FileSystemOffer::serialize_into` no longer
  silently truncates `DomainIdentifierLength` (8-bit) (#1091, #1129).
- `ci_ext::software_download`'s DSM-CC `DownloadInfoRequest`/
  `DownloadInfoResponse`/`DownloadCancel`/`DownloadDataRequest`/
  `DownloadDataBlock` no longer silently truncate `adaptationLength` (8-bit),
  `messageLength` (16-bit) or `privateDataLength` (16-bit) — a `DownloadDataBlock`
  with a 64 KiB+ block used to get a wrapped `messageLength` and `Ok` (#1091,
  #1129).
- `ci_ext::service_gateway::ServiceDescAck` and
  `ci_ext::broadcast_service_gateway::EitSectionAck`'s per-event
  `running_status` (3-bit) is no longer silently truncated on serialize
  (#1091, #1129).
- `ci_ext::resource_manager_v2`'s `ModuleIdSend`/`ModuleIdCommand` no longer
  silently truncate `module_id` (6-bit) (#1091, #1129).
- `length::decode` no longer accepts a `length_field_size` of 3 (the
  crate's own `encode_into` caps values at `0xFFFF` — two length bytes —
  and errors beyond that, so a decoded `length_field_size` of 3 was a value
  `encode_into` could never reproduce). Non-minimal long forms (e.g.
  `value = 5` sent as the 2-byte long form instead of the 1-byte short
  form) are still accepted: real hardware sends them (see
  `dvb-ci-runtime`'s `decodes_long_form_length_profile_reply`, #337) (#1091).
- `objects::ca_pmt::write_info_block` (shared by the EN 50221 `ca_pmt` and
  CI Plus `ci_plus::ca_support::MsCaPmt`) no longer fabricates
  `CaPmtCmdId::OkDescrambling` when a non-empty `CA_descriptor` loop is
  paired with `cmd_id: None`; it now returns `Error::InvalidObject` (#1091).
- `tpdu::ResponseTpdu::parse` now validates the status trailer's own
  `t_c_id` against the TPDU body's `t_c_id` instead of reading and
  discarding it (#1091).
- `objects::low_speed_comms::CommsCmd::serialize_into` now rejects a
  `command_id`/`params` combination Table 52 does not allow (e.g.
  `DisconnectOnChannel` paired with `CommsCmdParams::SetParams`) instead of
  emitting a self-inconsistent APDU (#1091).
- `ci_ext::software_download`'s DSM-CC header parsers (`parse_dsmcc_header`/
  `parse_dsmcc_data_header`) now validate `protocolDiscriminator`,
  `dsmccType`, `messageId` (against the message type being parsed) and
  `messageLength`, instead of only reading `transactionId`/`adaptationLength`
  and skipping past the rest — each of these DSM-CC messages is directly
  `Parse`-able with no outer framing, so `messageId` alone previously let one
  message type's bytes silently parse as a different one (#1091).
- `ci_plus::content_control::SacMessage` gained `try_to_bytes`, returning the
  serializer's error instead of `to_bytes`'s panic for a hand-built value
  whose `datatype` value exceeds `u16::MAX` (#1091).
- `ci_plus::low_speed_comms_v4::CommsIpConfigReply::serialize_into` now
  rejects `ip_config`/`connection_state` disagreeing (i.e. `ip_config` is
  `Some` under a state other than `Connected`, or `None` under `Connected`)
  — `parse` only reads `ip_config` when `connection_state == Connected`, so
  the other combination previously serialized bytes `parse` could not
  reproduce (#1091).

## [0.8.1] - 2026-08-30

### Fixed
- **#972**: `CaPmtReply::serialize_into` and `host_control::Replace::serialize_into`
  silently truncated PID values > 0x1FFF to 13 bits (the wire width). They now
  reject out-of-range PIDs with `Error::InvalidObject` instead of silently
  producing a different PID on the wire.

## [0.8.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

### Changed (Breaking)
- `SamplePayload` (`ci_plus::sample_decryption`) now carries
  `#[non_exhaustive]` (issue #806's non_exhaustive drift-guard audit). A
  downstream `match` on `SamplePayload` now needs a wildcard arm.

### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806).

## [0.7.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

## [0.6.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## 0.5.1 — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## 0.5.0 — 2026-06-23

### Added
- `builder::build_ca_pmt_for_caids(pmt, allowed, list_management, cmd_id)` —
  build a `ca_pmt` keeping only `CA_descriptor`s whose `CA_system_id` is in
  `allowed` (the intersection of the PMT's CAIDs and the CAM's advertised CAIDs).
  A CICAM rejects a `ca_pmt` carrying a CAID it does not support, so the host
  must transmit only the module's advertised CAIDs (#332).
- `CaPmtBuilt::retain_caids(&[u16])` — post-filter an already-built `ca_pmt` to a
  CAID allow-list (e.g. once the CAM's `ca_info` is known). `build_ca_pmt` is
  unchanged ("allow all").

## 0.4.1 — 2026-06-21

### Changed
- Value-enum accessors (`to_u8`/`to_u32`) are now `const fn` (const-init friendly). Non-breaking.

## 0.4.0 — 2026-06-21

Bundles three additive expansion phases (0.2.0/0.3.0 were never separately
published): EN 50221 completion, ETSI TS 101 699 DVB CI Extensions, and ETSI
TS 103 205 CI Plus extensions. No breaking changes to the 0.1.0 API.

### Added

DVB CI Extensions (ETSI TS 101 699) foundation — a new `ci_ext` module tree with
**resource-scoped** APDU dispatch ([`ci_ext::CiExtApdu`]). Unlike EN 50221, the
TS 101 699 resources reuse the same `0x9F80xx` tag values across resources
(Table 87), so they cannot join the global `AnyApdu`: `CiExtApdu::parse` keys on
the `resource_identifier()` first (masking out the 6-bit Module ID for `type = 1*`
resources via `classify`/`MODULE_ID_MASK`), then dispatches on the leading
`apdu_tag` within the selected resource. Each object is symmetric
`Parse`/`Serialize` with biting round-trip + field-mutation tests; serialize
rebuilds every byte from typed fields (no raw passthrough). Resources in this
pass:

- **Resource Manager v2** (§4.2.1, Tables 3-7, `0x00010042`): `ProfileEnq`,
  `ProfileReply`, `ProfileChanged`, `ModuleIdSend`, `ModuleIdCommand` (with
  `ModuleIdCommandKind`).
- **Application Information v2** (§5, Table 11, `0x00020042`): `ApplicationInfoEnq`,
  `ApplicationInfo`, `EnterMenu` — with the extended `ApplicationTypeV2` value set
  (Software_upgrade / Network_interface / Accessibility_aids / Unclassified) and
  the §5.1.2 "unrecognized → Unclassified" rule (`effective()`).
- **Power Manager** (§6.3, Tables 52-55, `0x00220041`): `ActivationStateChangeRequest`,
  `ActivationStateChangeAck` — with `ActivationState` and `ReplyCode`.
- **Event Manager** (§6.4, Tables 56-61, `0x00231ii1`): `EventRequest`,
  `EventRequestAck`, `EventNotification` — with `EventType` and `EventReply`.
- **Copy Protection** (§6.6, Tables 69-73, `0x00041ii1`): `CpQuery`, `CpReply`,
  `CpCommand`, `CpResponse` — with `CpStatus`.
- **StreamInput** (§6.1.2, Tables 12-20, `0x00801ii1`) — Type 'A' (TS-level) input
  modules: `DeliverySystemInfoReq`/`DeliverySystemInfoAck` (a `SystemIdentifier`
  list — Abstract / DVB-C / DVB-S / DVB-T), `ScanStartReq`, `ScanNextReq`
  (`9F8003`), `ScanAck` (`TSState` + 11-byte `TuningInformationMessage` +
  `ScanProgress`), `TuneTSReq` (optional 11-byte tuning message; absent =
  disconnect), `TuneTSAck`.
- **ServiceGateway** (Generic Service Gateway, §6.1.3, Tables 21-31) — Type 'B'
  service-level access (never instantiated alone; inherited by network-specific
  gateways): `ServiceListReq`/`ServiceListAck` (a `{OriginalNetworkID, ServiceID}`
  service-reference list), `ServiceListVersionReq`/`ServiceListVersionAck`,
  `ServiceListChanged`, `ServiceDescReq`/`ServiceDescAck` (SDT-modelled params —
  `running_status` resolved to **3 bits** per the byte budget — + verbatim SDT
  descriptor loop), `GetServiceReq`/`GetServiceAck` (with `EitResponseCode`-style
  flag bits + `ActualService`).
- **BroadcastServiceGateway** (§6.1.3.3, Tables 32-34, `0x00811ii1`) — Type 'B' on
  a broadcast network: `EITSectionReq`, `EITSectionAck` (`EitResponseCode` +
  EIT-modelled event loop with verbatim event descriptor loops). It **inherits all
  Generic Service Gateway calls**: `BroadcastServiceGatewayApdu` routes
  `9F8010`/`9F8011` to the EIT objects and delegates every other `9F80xx` tag to
  the wrapped `ServiceGatewayApdu`.
- **Status Query** (§6.2, Tables 35-51, `0x00211ii1`): `StatusQueryReq`, `TrapReq`,
  `GetNextItemReq`, `GetNextItemAck` (32-bit `StatusItem`s), `StatusAck` (a
  `StatusItem` + opaque `StatusBytes`) — with the `StatusItem` value enum. Plus the
  audience-metering item-content structures decoding those `StatusBytes`:
  `SelectionInformation` (Table 43, the nested input-port → output-port routing
  loop), `PortProfile` (Table 48), `ViewedService` (Table 49) and
  `ActivationStatus` (Table 50, with the `ActivationState` enum).
- **Application MMI** (§6.5, Tables 62-68, `0x00410041`): `RequestStart` (two
  length-prefixed strings), `RequestStartAck` (with the `AckCode` enum), `FileReq`,
  `FileAck` (`FileOK` flag + file bytes), `AppAbortReq`, `AppAbortAck`.
- **Download** (CAM firmware, §6.7, Tables 74-83, `0x00051041`): `DownloadEnquiry`,
  `DownloadReply` (each encapsulating one opaque DSM-CC U-N message),
  `UserAuthInitiate`, `UserAuthResult` (the 7-byte `BinaryId` + opaque payload).
  Plus the DSM-CC U-N Download message structures (ISO/IEC 13818-6, Tables 79-83):
  `DownloadInfoRequest`, `DownloadInfoResponse` (multi-module loop),
  `DownloadCancel`, `DownloadDataRequest`, `DownloadDataBlock` — with the firmware
  payload, compatibility-descriptor bodies, module info and private data carried as
  opaque borrowed `&[u8]` per §6.7.5.
- **CA Pipeline** (§6.8, Tables 84-86, `0x00061ii1`): `CaPipelineRequest`,
  `CaPipelineResponse`, `CaPipelineNotification` — each carrying an opaque
  `CASpecificData` byte blob (CA-system-specific encoding).

The remaining EN 50221 application objects, completing every Table 58 `apdu_tag`.
All are symmetric `Parse`/`Serialize` with biting round-trip + mutation tests and
PDF worked-example fixtures; serialize rebuilds every byte from typed fields (no
raw passthrough). The `_last`/`_more` chaining pairs are modeled as a single
struct with a `more: bool` that selects the tag and dispatches both tags to the
same `AnyApdu` variant.

- **Host Control** (§8.5.1, Tables 27-30): `Tune`, `Replace`, `ClearReplace`,
  `AskRelease`.
- **High-level MMI** (§8.6.5, Tables 46-51): `Text` (last/more), `Enq`, `Answ`
  (with `AnswId`), `Menu` (last/more), `MenuAnsw`, `List` (last/more); the nested
  `TEXT()` component is reused across Menu/List.
- **Low-level / display / scene / download MMI** (§8.6.2-8.6.4, Tables 34-45):
  `DisplayControl`, `DisplayReply` (graphics-characteristics / character-table
  list / mmi_mode_ack branches), `KeypadControl`, `Keypress`, `SubtitleSegment`
  (last/more), `DisplayMessage`, `SceneEndMark`, `SceneDoneMessage`,
  `SceneControl`, `SubtitleDownload` (last/more), `FlushDownload`, `DownloadReply`
  — with the `DisplayControlCmd`, `MmiMode`, `DisplayReplyId`, `KeypadControlCmd`,
  `DisplayMessageId` and `DownloadReplyId` value enums.
- **Low-Speed Communications** (§8.7.1, Tables 52-56): `CommsCmd` (with nested
  `ConnectionDescriptor`), `ConnectionDescriptor`, `CommsReply`, `CommsSend`
  (last/more), `CommsRcv` (last/more) — with the `CommsCommandId`,
  `ConnectionDescriptorType` and `CommsReplyId` value enums.

CI Plus extensions (ETSI TS 103 205) foundation — a new `ci_plus` module tree with
its own **resource-scoped** APDU dispatch ([`ci_plus::CiPlusApdu`]). CI Plus
resources have their own apdu_tag namespace that collides with EN 50221 / TS 101 699
(e.g. Multi-stream `0x9F92xx`, Content Control `0x9F90xx`, and the extended CA
Support `ca_pmt`/`ca_pmt_reply` reuse `0x9F8032`/`0x9F8033`), so they cannot join
the global `AnyApdu`: `CiPlusApdu::parse` keys on the `resource_identifier()` first
(`classify`/`CiPlusResource`), then dispatches on the leading `apdu_tag` within the
selected resource. Every object is symmetric `Parse`/`Serialize` with biting
round-trip + field-mutation + ≥2-element boundary tests; serialize rebuilds every
byte from typed fields (no raw passthrough). This pass:

- **Multi-stream resource** (§6.4.2, Tables 2-5, `0x00900041`):
  `CicamMultistreamCapability` (`9F9200`), `PidSelectReq` (`9F9201`, multi-PID loop
  with `critical_for_descrambling_flag`), `PidSelectReply` (`9F9202`, multi-PID loop
  with `PID_selection_flag` + per-PID `PID_selected_flag`).
- **Content Control multi-stream** (§6.4.3, Tables 6-13, `0x008C1041`): the
  printed-syntax extended APDUs `CcPinReply` (`9F9014`, optional `LTS_id` via
  `LTS_bound_flag`) and `CcPinEvent` (`9F9015`); plus the SAC protocol datatype
  model (`SacMessage`/`SacDatatype` with the `DatatypeId` enum — `LTS_id`=50,
  `cicam_license`=33, `PINcode`=39, `uri_message`=25, … — and the `OperatingMode`
  enum). Crypto/license/PIN payloads carried as opaque borrowed `&[u8]`. The
  remaining Table 6 APDUs defer to CI Plus V1.3 and are not encoded.
- **CA Support multi-stream** `ca_pmt`/`ca_pmt_reply` (§6.4.4, Tables 14/16):
  `MsCaPmt` (leading `LTS_id` + added `PMT_PID`) and `MsCaPmtReply` (leading
  `LTS_id`), as **standalone** directly-constructible/parseable typed structs with a
  `CaSupportApdu::parse(tag, body)` helper. TS 103 205 does **not** print a
  resource_id for the `resource_type = 2` variant (defers to CI Plus V1.3), so these
  are intentionally not wired into `CiPlusApdu`'s resource dispatch — no resource_id
  is invented.
- **CI Plus Sample-Mode descriptors** (§7.5.5.4, Tables 46/47):
  `CiplusInitializationVectorDescriptor` (`0xD0`) and
  `CiplusKeyIdentifierDescriptor` (`0xD1`) — TLV descriptors (`descriptor_tag` +
  `descriptor_length` + opaque body).
- **Multi-stream Host Control** (§6.4.5, Tables 17-22; base DVB Host Control v3
  §13.2, Tables 97-102; `0x00200081` / base v3 `0x00200043`): the implemented tune
  APDUs `TuneTripletReq` (`9F8409`), `TuneLcnReq` (`9F8407`), `TuneIpReq`
  (`9F8408`), `TunerStatusReq` (`9F840A`, header-only) and `TunerStatusReply`
  (`9F840B`, `num_dsd` loop) — each adding the §6.4.5 `background_tune_flag` to the
  base-v3 layout. The **two resource ids** both route to the
  `CiPlusResource::MultistreamHostControl` kind, carrying a `HostControlMode`
  (`MultiStream` vs `BaseV3`) that selects the **`tune_ip_req` reserved-bit
  divergence** (Table 21 = `reserved(1)` + `background_tune_flag`; Table 100 =
  `reserved(2)`, no `background_tune_flag`) — both layouts are modeled by the one
  `TuneIpReq` carrying its `mode`, serializing to distinct byte patterns.
  `tune_broadcast_req` / `tune_reply` / `ask_release(_reply)` are **deferred to CI
  Plus V1.3** (tags not printed in TS 103 205) and intentionally not encoded.
- **Sample decryption** (§7.4, Tables 30-39, `0x00920041`): `SdInfoReq`
  (`9F9800`, header-only) / `SdInfoReply` (`9F9801`, `drm_system_id` + 128-bit
  `drm_uuid` lists) / `SdStart` (`9F9802`) / `SdStartReply` (`9F9803`, with the
  `TransmissionStatus` and `DrmStatus` value enums) / `SdUpdate` (`9F9804`) /
  `SdUpdateReply` (`9F9805`). `SdStart`/`SdUpdate` share the `ts_flag`-selected
  `SamplePayload` (TS-level metadata-record loop vs per-`track_PID` Sample-Track
  loop of `DrmMetadataRecord`s); the `drm_metadata_byte` blobs (pssh/sinf/CASD/MPD/
  OSDT per Table 34) are opaque borrowed `&[u8]`. (`CiPlusApdu` gains a lifetime
  parameter to carry the borrowed Host-Control / Sample-decryption bodies.)
- **CICAM Player** (§8.8, Tables 48-71, `0x00930041`): the full 16-APDU set
  `9FA000`–`9FA00F` — `PlayerVerifyReq`/`PlayerVerifyReply` (with
  `PlayerVerifyStatus`), `PlayerCapabilitiesReq`/`PlayerCapabilitiesReply` (a
  `ComponentType` loop), `PlayerStartReq` (input/output bitrates +
  `linearChannel` + opaque PMT loop) / `PlayerStartReply` (with `InputStatus`),
  `PlayerPlayReq`, `PlayerStatusError` (`valid_LTS_id` + `PlayStatus`, Table 59),
  `PlayerControlReq` (`Command`-selected `ControlCommand::{SetPosition(seek_mode
  +signed seek_position), SetSpeed(signed speed), Reserved}`), `PlayerInfoReq`/
  `PlayerInfoReply` (duration/position/signed speed), `PlayerStop`, `PlayerEnd`,
  `PlayerAssetEnd` (`beginning` flag, reserved `0x7F`), `PlayerUpdateReq` (opaque
  PMT loop) and `PlayerUpdateReply` (with `UpdateStatus`). The Table 69
  `CICAM_player_start_reply_tag` copy/paste slip is corrected to the authoritative
  `0x9FA00F` (`CICAM_player_update_reply`), asserted in a test. `service_location`
  XML / `PMT_byte` bodies are opaque borrowed `&[u8]`. Wired into `CiPlusApdu`.
- **Auxiliary File System / CICAM file retrieval** (§9, Tables 72-75,
  `0x00910041`): `FileSystemOffer` (`9F9400`, opaque `DomainIdentifier`) and
  `FileSystemAck` (`9F9401`, with `AckCode`, Table 74). `FileRequest` (`9F9402`) /
  `FileAcknowledge` (`9F9403`) have **only their tags + direction** established in
  TS 103 205 — bodies defer to CI Plus V1.3 §14.5.1/§14.5.2 (proprietary), so they
  are modeled as opaque-body APDUs (verbatim borrowed `&[u8]`, layout not
  invented). Wired into `CiPlusApdu`.
- **Low-Speed Comms v4 extensions** (§10, Tables 76-89, `low_speed_comms_v4`):
  `CommsInfoReq` (`9F8C07`, header-only) / `CommsInfoReply` (`9F8C08`, `LTS_id` +
  `status` + 128-bit source IP + `source_port` + 13-bit `inputDeliveryPID`),
  `CommsIpConfigReq` (`9F8C09`, header-only) / `CommsIpConfigReply` (`9F8C0A`,
  `ConnectionState` + 48-bit MAC + optional connected-state `IpConfig` with a
  DNS-server loop), plus the Comms Cmd `HybridDescriptor` (Table 83, `0x05`) and
  `MulticastDescriptor` (Table 85, `0x06`, `IpProtocolVersion` + `include_sources`
  + source-address loop). `ConnectionState` is treated as a strict 2-bit field
  (Table 80's `0x10-0x11` reserved range is a spec typo; not encoded). The base
  `comms_cmd`/`reply`/`send`/`rcv` APDUs and the LSC **resource_id** defer to CI
  Plus V1.3 — these v4 extensions are **standalone** typed structs with an
  `LscV4Apdu::parse(tag,body)` helper (+ `parse_ip_config_reply` for the
  allocating reply), **not** wired into `CiPlusApdu` (no invented resource_id).
- **URI v3** (§11, Tables 90-92, `uri`): `UriMessage` — the fixed 64-bit
  `uri_message` (`protocol_version` + `aps` + `ict` + an `EmiData` enum carrying
  the `emi_copy_control_info`-selected fields: `rct` for `0b00`, `dot`+`rl` for
  `0b11`, `trick_mode_control_info` for `0b10`, Table 92). Carried as a SAC
  datatype (datatype_id 25), so it is a **standalone** typed struct (full
  `Parse`/`Serialize`), not a resource — usable from the Content Control SAC layer.

## 0.1.0 — 2026-06-20

### Added

Initial release — DVB Common Interface (ETSI EN 50221) wire protocol, `#![no_std]`
(+ `alloc`). Every type is symmetric `dvb_common::Parse` / `Serialize` with
length fields computed from content and biting round-trip tests.

- **APDU framework**: `ApduTag` (3-byte ASN.1 tag) with named Table 58 constants;
  `length::{decode, encode_into, encoded_len}` (the EN 50221 ASN.1-style
  `length_field`, §7 Table 1); `AnyApdu` tag dispatch built from a single
  `declare_apdus!` list (Def-trait + drift test, mirroring `dvb-si`/`dvb-scte35`);
  4-octet `ResourceId` with the public Table 57 resource constants.
- **CA support** (§8.4.3): `ca_info_enq` / `ca_info`, `ca_pmt`, `ca_pmt_reply`,
  with the `ca_pmt_list_management`, `ca_pmt_cmd_id` and `CA_enable` value enums.
- **CA_PMT builder** (`builder::build_ca_pmt`): projects a `dvb-si` `PmtSection`
  into a `ca_pmt`, stripping all non-CA descriptors and keeping `CA_descriptor`s
  (tag `0x09`) at programme + ES level per §8.4.3.4. Tested against a real
  TSDuck-captured PMT and a multi-ES CA-protected PMT.
- **Application Information** (§8.4.2): `application_info_enq` / `application_info`
  / `enter_menu`, with the `application_type` enum.
- **Resource Manager** (§8.4.1): `profile_enq` / `profile` (reply) /
  `profile_change`.
- **Date-Time** (§8.5.2): `date_time_enq` / `date_time` (optional signed
  `local_offset`).
- **MMI** (§8.6.2.1): `close_mmi` with the `close_mmi_cmd_id` enum.
- **Session layer SPDUs** (§7.2): `open` / `create` / `close` session
  request + response, `session_number`, and the `session_status` value enum.
- **Transport layer TPDUs** (Annex A §A.4.1): C_TPDU / R_TPDU (with the mandatory
  Status Byte), the connection-management objects (Create/Delete/Request/New_T_C,
  C_T_C_Reply/D_T_C_Reply, T_C_Error) and `SB_value`.
- `examples/`: `build_ca_pmt` and `parse_apdu`.

### Deferred to a follow-up

- MMI **high-level** objects (text / enq / answ / menu / list, Tables 46-51) and
  the MMI low-level/display objects.
- **Host Control** (tune / replace) and **Low-Speed Communications** resources.

Their `apdu_tag`s are retained in `private/specs-verified/dvb/dvb-ci/en_50221/apdu-tag-values.md`; until typed
they parse as `AnyApdu::Unknown` (raw body preserved, lossless round-trip). CI+
crypto (the CC resource) and the PC-Card hardware transport remain out of scope.

