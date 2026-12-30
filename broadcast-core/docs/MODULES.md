# broadcast-core modules

[broadcast-core README](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/README.md) · [docs.rs](https://docs.rs/broadcast-core) · Other pages: [stability](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/docs/STABILITY.md)

Every public module of `broadcast-core`, and what it holds. The crate README is [here](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/README.md).

| Path | What it is |
|---|---|
| `traits` (`Parse`, `ParsePrefix`, `ParseWith`, `Serialize`) | The symmetric parse/serialize contract every wire type implements, re-exported at the crate root (the root re-exports these four traits and nothing else). `ParseWith` bounds work or nesting through the caller's limits; `ParsePrefix` returns the bytes a length-delimited structure took. |
| `len` | Range-checked narrowing for wire length/count fields (`fit_u8`, `fit_u16`, `fit_bits`, `fit_mask`, …) and `check_limit`, the read-side twin that reports a caller-supplied limit exceeded. |
| `bits` | Backing MSB-first `BitReader`, `BitWriter` and growable `BitBuf`; `BitError` carries the shared kinds. |
| `error` | The shared failure kinds (`BufferTooShort`, `FieldOverflow`, `CrcMismatch`, `LimitExceeded`, …), each `#[non_exhaustive]` with a `const fn new`, and `WireError`, all of them as one enum. |
| `ids` (`TrackId`) | The one track identity the box layer, the muxing hub and damage reports share. |
| `range` (`ByteRange`) | An absolute byte range of the input, with a checked end. |
| `stage` (`Stage`, `Demand`, `Instant`) | The streaming-stage contract and the nanosecond monotonic clock it is driven on. |
| `damage` | The report of content a reader skipped, and the caller's policy for it; a report may cover a run of consecutive units (`DamageLocation::count`). |
| `units` | Decimal time-unit and byte ratios. |
| `reserved` | Typed runs of reserved bits that round-trip what was parsed, including `FieldValue<BITS>` for a catch-all arm's wire bits. |
| `timescale` (`timescale!`) | A non-zero media timescale and wrap-safe rescaling. |
| `cenc` (`cenc::CencScheme`) | The container-independent CENC scheme identity: `cenc`, `cens`, `cbc1`, `cbcs`. |
| `wire` | The checked `Reader` cursor and `Writer`, with big-endian, little-endian, signed and 24/48-bit forms, and `field::<N>()` for an offset the caller already holds; the one bounded LEB128 reader and writer (`read_leb128`, `write_leb128`, `write_leb128_padded`, `leb128_width`) shared by AV1 and IAMF. |
| `impl_spec_display!` | The `Display`-from-`name()` macro every public spec enum uses. |
| `spec_enum!` | A spec code table written once, one row per code (single codes and ranges), generating the enum, `from_*`/`to_*`, `name()` and `Display`. |
