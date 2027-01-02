# DVB-SI data carousel types

[dvb-si on docs.rs](https://docs.rs/dvb-si) · [README][crate-readme] · [Types][index] · [Tables][tables] · [Descriptors][descriptors] · [Scoped Descriptors][scoped_descriptors] · [Private Descriptors][private_descriptors] · [Carousel][carousel] · [Coded Values][coded_values] · [Standards][standards] · [Not Typed][not_typed]

DSM-CC sections, download messages and the BIOP object-carousel messages. Generated: see the [index][index].

<!-- BEGIN GENERATED: dvb-si-carousel (tools/gen-dvbsi-types-doc.py) -->
| What it is | Fields |
|---|---|
| [`Ior`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Ior.html)<br>`carousel::biop::ior`<br>read + write · bytes kept: `type_id` | `type_id`: `&'a [u8]`<br>`profiles`: `Vec<`[`TaggedProfile`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/enum.TaggedProfile.html)`<'a>>` |
| [`ObjectKind`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/enum.ObjectKind.html)<br>`carousel::biop::ior`<br>write | variants: `Directory`, `File`, `Stream`, `ServiceGateway`, `StreamEvent`, `Unknown` |
| [`BiopMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/enum.BiopMessage.html)<br>`carousel::biop::message`<br>write | variants: `Directory`, `File`, `ServiceGateway`, `Stream`, `StreamEvent` |
| [`DirectoryMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.DirectoryMessage.html)<br>`carousel::biop::message`<br>write · bytes kept: `object_key`, `object_info` | `object_kind`: `[u8; OBJECT_KIND_DATA_LEN]`<br>`object_key`: `&'a [u8]`<br>`object_info`: `&'a [u8]`<br>`service_context`: `Vec<`[`ServiceContext`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceContext.html)`<'a>>`<br>`bindings`: `Vec<`[`Binding`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.Binding.html)`<'a>>` |
| [`FileMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.FileMessage.html)<br>`carousel::biop::message`<br>write · bytes kept: `object_key`, `object_info_extra`, `content` | `object_key`: `&'a [u8]`<br>`content_size`: `u64`<br>`object_info_extra`: `&'a [u8]`<br>`service_context`: `Vec<`[`ServiceContext`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceContext.html)`<'a>>`<br>`content`: `&'a [u8]` |
| [`ModuleInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ModuleInfo.html)<br>`carousel::biop::message`<br>read + write | `module_timeout`: `u32`<br>`block_timeout`: `u32`<br>`min_block_time`: `u32`<br>`taps`: `Vec<`[`Tap`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Tap.html)`<'a>>`<br>`user_info`: [`CarouselDescriptorLoop`](https://docs.rs/dvb-si/latest/dvb_si/descriptors/carousel/struct.CarouselDescriptorLoop.html)`<'a>` |
| [`ServiceGatewayInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceGatewayInfo.html)<br>`carousel::biop::message`<br>read + write · bytes kept: `user_info` | `ior`: [`Ior`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Ior.html)`<'a>`<br>`download_taps`: `Vec<`[`Tap`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Tap.html)`<'a>>`<br>`service_context`: `Vec<`[`ServiceContext`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceContext.html)`<'a>>`<br>`user_info`: `&'a [u8]` |
| [`StreamEventMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamEventMessage.html)<br>`carousel::biop::message`<br>write · bytes kept: `object_key`, `object_info_extra` | `object_key`: `&'a [u8]`<br>`stream_info`: [`DsmStreamInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.DsmStreamInfo.html)`<'a>`<br>`event_names`: `Vec<&'a [u8]>`<br>`object_info_extra`: `&'a [u8]`<br>`service_context`: `Vec<`[`ServiceContext`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceContext.html)`<'a>>`<br>`taps`: `Vec<`[`Tap`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Tap.html)`<'a>>`<br>`event_ids`: `Vec<u16>` |
| [`StreamMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.StreamMessage.html)<br>`carousel::biop::message`<br>write · bytes kept: `object_key`, `object_info_extra` | `object_key`: `&'a [u8]`<br>`stream_info`: [`DsmStreamInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.DsmStreamInfo.html)`<'a>`<br>`object_info_extra`: `&'a [u8]`<br>`service_context`: `Vec<`[`ServiceContext`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/message/struct.ServiceContext.html)`<'a>>`<br>`taps`: `Vec<`[`Tap`](https://docs.rs/dvb-si/latest/dvb_si/carousel/biop/ior/struct.Tap.html)`<'a>>` |
| [`DownloadDataBlock`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.DownloadDataBlock.html)<br>`carousel::messages`<br>read + write · bytes kept: `adaptation`, `block_data` | `download_id`: `u32`<br>`adaptation`: `&'a [u8]`<br>`module_id`: `u16`<br>`module_version`: `u8`<br>`block_number`: `u16`<br>`block_data`: `&'a [u8]` |
| [`GroupInfoIndication`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.GroupInfoIndication.html)<br>`carousel::messages`<br>read + write | `groups`: `Vec<`[`GroupInfo`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/struct.GroupInfo.html)`<'a>>` |
| [`UnMessage`](https://docs.rs/dvb-si/latest/dvb_si/carousel/messages/enum.UnMessage.html)<br>`carousel::messages`<br>read + write | variants: `Dsi`, `Dii` |
<!-- END GENERATED: dvb-si-carousel -->

[carousel]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CAROUSEL.md
[coded_values]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CODED-VALUES.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md
[descriptors]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESCRIPTORS.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/NOT-TYPED.md
[private_descriptors]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/PRIVATE-DESCRIPTORS.md
[scoped_descriptors]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/SCOPED-DESCRIPTORS.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/STANDARDS.md
[tables]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TABLES.md
