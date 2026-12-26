# DVB-SI data carousel types

DSM-CC sections, download messages and the BIOP object-carousel messages. Generated: see the [index](../DVB-SI-TYPES.md).

<!-- BEGIN GENERATED: dvb-si-carousel (tools/gen-dvbsi-types-doc.py) -->
| Type | Module | Typed fields | Read/write |
|---|---|---|---|
| [`Ior`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Ior.html) | `carousel::biop::ior` | `type_id` (bytes), `profiles` (bytes kept: type_id) | read + write |
| [`ObjectKind`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/enum.ObjectKind.html) | `carousel::biop::ior` | variants: `Directory`, `File`, `Stream`, `ServiceGateway`, `StreamEvent`, `Unknown` | write |
| [`BiopMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/enum.BiopMessage.html) | `carousel::biop::message` | variants: `Directory`, `File`, `ServiceGateway`, `Stream`, `StreamEvent` | write |
| [`DirectoryMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.DirectoryMessage.html) | `carousel::biop::message` | `object_kind`, `object_key` (bytes), `object_info` (bytes), `service_context`, `bindings` (bytes kept: object_key, object_info) | write |
| [`FileMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.FileMessage.html) | `carousel::biop::message` | `object_key` (bytes), `content_size`, `object_info_extra` (bytes), `service_context`, `content` (bytes) (bytes kept: object_key, object_info_extra, content) | write |
| [`ModuleInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ModuleInfo.html) | `carousel::biop::message` | `module_timeout`, `block_timeout`, `min_block_time`, `taps`, accessors: `compressed_module_descriptor`, `descriptors` | read + write |
| [`ServiceGatewayInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceGatewayInfo.html) | `carousel::biop::message` | `ior`, `service_context`, `user_info` (bytes) (bytes kept: user_info) | read + write |
| [`StreamEventMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamEventMessage.html) | `carousel::biop::message` | `object_key` (bytes), `stream_info`, `event_names`, `object_info_extra` (bytes), `service_context`, `taps`, `event_ids` (bytes kept: object_key, object_info_extra) | write |
| [`StreamMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamMessage.html) | `carousel::biop::message` | `object_key` (bytes), `stream_info`, `object_info_extra` (bytes), `service_context`, `taps` (bytes kept: object_key, object_info_extra) | write |
| [`DownloadDataBlock`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.DownloadDataBlock.html) | `carousel::messages` | `download_id`, `adaptation` (bytes), `module_id`, `module_version`, `block_number`, `block_data` (bytes) (bytes kept: adaptation, block_data) | read + write |
| [`GroupInfoIndication`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.GroupInfoIndication.html) | `carousel::messages` | `groups` | read + write |
| [`UnMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/enum.UnMessage.html) | `carousel::messages` | variants: `Dsi`, `Dii` | read + write |
<!-- END GENERATED: dvb-si-carousel -->
