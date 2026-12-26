# DVB-SI types: tables, descriptors, carousel and coded values

[dvb-si on docs.rs](https://docs.rs/dvb-si) · [README](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md) · [Types](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md) · [Tables](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TABLES.md) · [Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESCRIPTORS.md) · [Scoped Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/SCOPED-DESCRIPTORS.md) · [Private Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/PRIVATE-DESCRIPTORS.md) · [Carousel](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CAROUSEL.md) · [Coded Values](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CODED-VALUES.md) · [Standards](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/STANDARDS.md) · [Not Typed](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/NOT-TYPED.md)

What the [`dvb-si`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md) crate types: ETSI EN 300 468 Service Information, MPEG-2 PSI and the DSM-CC data carousel, with the tag, Rust type, fields and standard of each. Generated from the crate's source; do not edit by hand (`python3 tools/gen-dvbsi-types-doc.py`, checked by `--check` in CI).

<!-- BEGIN GENERATED: dvb-si-types-index (tools/gen-dvbsi-types-doc.py) -->
## Totals

- **31** table section types, dispatched by `table_id` through `declare_tables!` (`dvb_si::tables::AnyTableSection`).
- **246** descriptor types in total: 118 by `descriptor_tag`, 30 by `descriptor_tag_extension`, 24 MPEG-2 extension bodies, 21 in the AIT scope, 15 in the INT scope, 13 in the UNT scope, 3 in the RNT scope, 11 in the data-carousel scope and 11 private descriptors that a caller opts into by `private_data_specifier`.
- **12** carousel and BIOP message types with both a read and a write path (DSM-CC sections, DSI/DII/DDB, BIOP messages, IOR).
- **135** coded values are typed as enums with a `name()` label and `Display` (service types, stream types, running status, charsets, linkage types, and so on).
- 16 of the table and descriptor types hold their whole body as bytes (the standard leaves it to another specification); each is marked in its row.

| Page | Covers | Rows |
|---|---|---|
| [Tables](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TABLES.md) | every `table_id` the crate parses | 31 |
| [Descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESCRIPTORS.md) | `descriptor_tag`, `descriptor_tag_extension` and MPEG-2 extension descriptors | 172 |
| [Scoped descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/SCOPED-DESCRIPTORS.md) | AIT, INT, UNT, RNT and data-carousel descriptor namespaces | 63 |
| [Private descriptors](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/PRIVATE-DESCRIPTORS.md) | descriptors valid only under a `private_data_specifier` | 11 |
| [Data carousel](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CAROUSEL.md) | DSM-CC and BIOP messages | 12 |
| [Coded values](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CODED-VALUES.md) | enums with spec labels | 135 |
| [Standards](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/STANDARDS.md) | editions implemented, counts per area | - |
| [Not typed](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/NOT-TYPED.md) | codes a standard allocates that are not typed yet | - |

## What "typed" means here

- A table or descriptor is typed when the crate parses it into a Rust struct whose fields are the syntax elements of the standard and writes it back byte for byte. A field marked *(bytes)* is kept as bytes, either because the standard leaves its content to another specification or because its meaning depends on a private value the caller supplies. Descriptor and section loops are typed separately and are walked with the descriptor parsers.
- An allocated tag the crate does not parse is not in these pages; it surfaces as an `Unknown` variant with its bytes kept. [`dvb-si`'s coverage reference](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md) states what each standard allocates.
- *Read/write*: `Parse` and `Serialize` (or `ParseWith` for a type the caller's limits bound).
- Fields are shown as `name`: Rust type, linked where the type is one of the crate's. Fields that only carry what an exact round trip needs (reserved bits, `bits`, `trailing` bytes, `order`) come last, in small type, after *round trip*: ignore them when reading a layout. A struct whose fields are private lists its accessors with their return types instead.
- Names and clauses come from each module's own documentation; field names are those of the Rust types.
- Rust type links go to docs.rs at the latest published `dvb-si`; a type added since the last release is not there yet.
<!-- END GENERATED: dvb-si-types-index -->
