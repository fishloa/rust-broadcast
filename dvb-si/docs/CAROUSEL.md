# DVB-SI data carousel types

[dvb-si on docs.rs](https://docs.rs/dvb-si) · [README](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md) · [Types](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md) · [Tables](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TABLES.md) · [Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESCRIPTORS.md) · [Scoped Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/SCOPED-DESCRIPTORS.md) · [Private Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/PRIVATE-DESCRIPTORS.md) · [Carousel](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CAROUSEL.md) · [Coded Values](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CODED-VALUES.md)

DSM-CC sections, download messages and the BIOP object-carousel messages. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md).

<!-- BEGIN GENERATED: dvb-si-carousel (tools/gen-dvbsi-types-doc.py) -->
| Type, module, typed fields, read/write |
|---|
| [`Ior`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Ior.html)<br>`carousel::biop::ior`, read + write<br>Fields: `type_id` (bytes), `profiles` (bytes kept: type_id) |
| [`ObjectKind`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/enum.ObjectKind.html)<br>`carousel::biop::ior`, write<br>Fields: variants: `Directory`, `File`, `Stream`, `ServiceGateway`, `StreamEvent`, `Unknown` |
| [`BiopMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/enum.BiopMessage.html)<br>`carousel::biop::message`, write<br>Fields: variants: `Directory`, `File`, `ServiceGateway`, `Stream`, `StreamEvent` |
| [`DirectoryMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.DirectoryMessage.html)<br>`carousel::biop::message`, write<br>Fields: `object_kind`, `object_key` (bytes), `object_info` (bytes), `service_context`, `bindings` (bytes kept: object_key, object_info) |
| [`FileMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.FileMessage.html)<br>`carousel::biop::message`, write<br>Fields: `object_key` (bytes), `content_size`, `object_info_extra` (bytes), `service_context`, `content` (bytes) (bytes kept: object_key, object_info_extra, content) |
| [`ModuleInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ModuleInfo.html)<br>`carousel::biop::message`, read + write<br>Fields: `module_timeout`, `block_timeout`, `min_block_time`, `taps`, accessors: `compressed_module_descriptor`, `descriptors` |
| [`ServiceGatewayInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceGatewayInfo.html)<br>`carousel::biop::message`, read + write<br>Fields: `ior`, `service_context`, `user_info` (bytes) (bytes kept: user_info) |
| [`StreamEventMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamEventMessage.html)<br>`carousel::biop::message`, write<br>Fields: `object_key` (bytes), `stream_info`, `event_names`, `object_info_extra` (bytes), `service_context`, `taps`, `event_ids` (bytes kept: object_key, object_info_extra) |
| [`StreamMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamMessage.html)<br>`carousel::biop::message`, write<br>Fields: `object_key` (bytes), `stream_info`, `object_info_extra` (bytes), `service_context`, `taps` (bytes kept: object_key, object_info_extra) |
| [`DownloadDataBlock`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.DownloadDataBlock.html)<br>`carousel::messages`, read + write<br>Fields: `download_id`, `adaptation` (bytes), `module_id`, `module_version`, `block_number`, `block_data` (bytes) (bytes kept: adaptation, block_data) |
| [`GroupInfoIndication`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.GroupInfoIndication.html)<br>`carousel::messages`, read + write<br>Fields: `groups` |
| [`UnMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/enum.UnMessage.html)<br>`carousel::messages`, read + write<br>Fields: variants: `Dsi`, `Dii` |
<!-- END GENERATED: dvb-si-carousel -->
