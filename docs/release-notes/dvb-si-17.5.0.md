# dvb-si 17.5.0

_Released 2026-12-30._

Lockstep minor for `dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance` and `dvb-tools`, from 17.4.0 to 17.5.0. `dvb-si` adds typed readers and writers for the remaining complex descriptors (linkage, data broadcast, MPEG-4 muxcode, M4Mux buffer size, MPEG-4 audio extension, AC-4), new stream descriptor types for DSM-CC stream events and NPT references, and the typed selectors of data broadcast. The old byte-only readers are deprecated and stay until the next breaking version, so 17.4 callers build unchanged. `dvb-tools` dump prints the new typed content.

## What is new

- **Linkage descriptor**: `LinkageDescriptor::typed_data()` reads the tail of linkage types 0x09, 0x0A, 0x0B, 0x0C, 0x20 and 0x21 as `LinkageData::{SsuService, SsuScan, IpMacNotification, IpMacScan, DownloadableFonts, NativeIpBootstrap}`; a user-defined tail is `LinkageData::UserDefined`, a malformed tail `LinkageData::Unparsed { bytes, error }` (never an error). Every new variant serializes. Parsing still yields `LinkageData::Other` for these types; the JSON form gains `typed_data` beside it.
- **Data broadcast**: `DataBroadcastDescriptor::typed_selector()` reads `data_broadcast::Selector` (multiprotocol encapsulation, data carousel, object carousel, higher protocols, application announcement); `DataBroadcastIdDescriptor::typed_selector()` reads the extended `IdSelector` (`IpMacNotification`, `ApplicationTypes` beside `Ssu`). `with_selector` builds either from the typed value; JSON gains `typed_selector`. New `DATA_BROADCAST_ID_*` constants; `IdSelector` implements `Serialize`.
- **MPEG-4 descriptors**: `MuxcodeDescriptor::typed_entries()` (`MuxCodeTable::{Entries, Unparsed}`), `FmxBufferSizeDescriptor::typed_buffers()` (default and per-channel M4Mux buffer sizes), `Mpeg4AudioExtensionDescriptor::typed_audio_specific_config()` (`AudioConfig::{Absent, Typed, Unparsed}` through `broadcast-bitstream`), with `with_entries`, `with_buffers` and `with_audio_specific_config`.
- **AC-4**: `Ac4::dsi()` reads the descriptor's `ac4_toc_len` run as `broadcast_bitstream::ac4_dsi::Ac4DsiV1` on demand; `Ac4Dsi::{Absent, Typed, Unparsed { bytes, error }}` tells absent, typed and damaged or other-version records. `Ac4DsiV1::to_bytes` gives bytes to build a descriptor. JSON gains `ac4_dsi` beside `toc`. Note: the field EN 300 468 D.7 names `ac4_toc` is defined as the `ac4_dsi` record, not as `ac4_toc()`.
- **New descriptors**: `descriptors::stream::StreamEventDescriptor` (tag 0x1A, the HbbTV/MHP "do it now" trigger and scheduled stream event) and `NptReferenceDescriptor` (tag 0x17), both dispatched by `AnyDescriptor` and `DescriptorTag`. The 33-bit NPT and scale fields keep the unsigned wire bit pattern with `*_signed()` views. Tags 0x16, 0x18 and 0x19 stay `Unknown`.
- **Stream descriptor list for `table_id` 0x3D**: `descriptors::stream::{AnyStreamDescriptor, parse_stream_loop, StreamDescriptorLoop}`, in their own tag space (so ARIB tag 0x40 there stays `Unknown`). `DsmccSection::stream_descriptors` and `stream_descriptor_selector`; `StreamDescriptorSelector` types the `table_id_extension`.
- **New dependency**: `dvb-si` now depends on `broadcast-bitstream` (no_std, features `aac` and `ac4`).
- Example `stream_events`.

## Deprecated (removed in the next breaking version)

- `LinkageData::Other`: read through `LinkageDescriptor::typed_data`, build with the typed variants or `LinkageData::UserDefined`.
- `DataBroadcastDescriptor::selector`, `DataBroadcastIdDescriptor::id_selector`, `id_selector_decoded` and `IdSelector::parse`.
- `MuxcodeDescriptor::mux_code_table_entries`, `FmxBufferSizeDescriptor::{default_flex_mux_buffer_descriptor, flex_mux_buffer_descriptors}`, `Mpeg4AudioExtensionDescriptor::audio_specific_config`.
- `Ac4::toc`.

The old readers keep their current behaviour until removal.

## Other changes

- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; `name()` of these enums is now a `const fn`. `UpdateMethod` is one of them: names, codes, labels and `Display` are unchanged, and `Reserved` is now declared after `PrivateUse`, which only matters to a serde format that stores a variant's position.
- Documentation: the notes on `IOD_descriptor`, `ODUpdate_descriptor`, the M4Mux descriptors, `MPEG-4_audio_extension_descriptor` and the ISO/IEC 14496 sections no longer call 14496-1 and 14496-3 unavailable and say what keeps the rest as bytes. Coverage counts: 118 auto-dispatched descriptors; the 0x16-0x1A allocation row is split per tag. The README states what the crate reads or writes from each standard (#5269).

## Upgrading

No code change is needed: nothing is removed and parsing yields the same values. Move to the typed accessors before the next breaking version. `dvb-tools` 17.5.0 prints the new typed content in `dump`.

---

Published from tag `v17.5.0`.
