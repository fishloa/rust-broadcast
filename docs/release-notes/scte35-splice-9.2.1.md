# scte35-splice 9.2.1

_Released 2027-01-01._

For code that writes SCTE-35 splice descriptors: a descriptor whose body does not fit the 8-bit length is refused instead of writing a length of 255, and two fields follow their syntax tables again.

## Fixed

- `dvb_ta::StreamEventPayload` writes its three `reserved_zero_future_use` bits as 0; they were written as 1 (#5286).
- A splice descriptor no longer writes a `descriptor_length` of 255 (ANSI/SCTE 35 2023r1 §10.2.1 limits it to 254): a body that would need 255 or more is refused with `Error::FieldOverflow` (`write_header`, `SegmentationDescriptor`, `DvbDasDescriptor`) (#5294). `AnySpliceDescriptor::Unknown` is the exception: a parsed descriptor of length 255 is written back byte for byte.

## Changed

- `SegmentationTypeId::has_sub_segments` stays false for types 0x3C and 0x3E, following the syntax table; reading still accepts both wire forms and keeps every byte (#5294).
- Code tables are declared once, one row per code; `name()` of these enums is now a `const fn`.

## Upgrading

No API break. A caller that built a descriptor of 255 bytes now gets `Error::FieldOverflow`.

---

Published from tag `scte35-splice-v9.2.1`.
