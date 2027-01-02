# broadcast-core

[![crates.io](https://img.shields.io/crates/v/broadcast-core.svg)](https://crates.io/crates/broadcast-core)
[![docs.rs](https://img.shields.io/docsrs/broadcast-core)](https://docs.rs/broadcast-core)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

The shared base of the rust-broadcast crates: the `Parse` and `Serialize` traits that turn bytes into a typed value and back, plus the checked helpers those implementations share (field widths, bit I/O, error kinds, timescales).

```toml
[dependencies]
broadcast-core = "0.1"
# no_std + alloc without serde:
# broadcast-core = { version = "0.1", default-features = false }
```

## Quick start

Implement the contract for a three-byte header, then parse it, serialize it again and get the same bytes:

```rust
use broadcast_core::error::WireError;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

#[derive(Debug, PartialEq)]
struct Header {
    tag: u8,
    length: u16,
}

const HEADER_LEN: usize = 3;

impl<'a> Parse<'a> for Header {
    type Error = WireError;
    fn parse(bytes: &'a [u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(bytes);
        Ok(Header { tag: r.u8("tag")?, length: r.u16("length")? })
    }
}

impl Serialize for Header {
    type Error = WireError;
    fn serialized_len(&self) -> usize {
        HEADER_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize, WireError> {
        let mut w = Writer::new(buf);
        w.u8(self.tag, "tag")?;
        w.u16(self.length, "length")?;
        Ok(w.position())
    }
}

let wire = [0x48, 0x01, 0x2C];
let header = Header::parse(&wire)?;
assert_eq!(header, Header { tag: 0x48, length: 300 });
assert_eq!(header.try_to_bytes()?, wire);
assert!(matches!(Header::parse(&wire[..2]), Err(WireError::BufferTooShort(_))));
# Ok::<(), WireError>(())
```

## What it does

- `Parse`, `ParsePrefix`, `ParseWith` and `Serialize`: the symmetric pair every wire type in the workspace implements. `ParseWith` takes the caller's limits; `ParsePrefix` reports how many bytes a length-delimited structure used.
- Checked readers and writers: byte cursors (`wire`), MSB-first bit I/O (`bits`), range-checked narrowing of length and count fields (`len`), typed reserved-bit runs (`reserved`).
- Shared vocabulary: error kinds (`error`), track identity (`ids`), byte ranges (`range`), media timescales (`timescale`), time-unit ratios (`units`), the CENC scheme identity (`cenc`), the damage report of a best-effort reader (`damage`).
- The streaming `Stage` contract and a nanosecond monotonic `Instant` (`stage`).
- `Profile`, the class of deployment a limit preset is sized for.

Every module is listed in [docs/MODULES.md][modules].

## What it does not do

- It implements no media or broadcast format. Those are in the format crates built on it.
- It carries no CRC, no 33-bit clock arithmetic, no XML reader and no HTTP helpers. These are in `broadcast-common` and `broadcast-net`.
- It has no error enum for formats: only the cross-cutting kinds (short buffer, field overflow, CRC mismatch, invalid sync, limit exceeded). Each crate wraps them in its own `Error`.
- It chooses no limit, timeout or retry count; no limit struct has a `Default`.
- The API is not frozen. This is `0.1`; the intent is to freeze at `1.0`. See [docs/STABILITY.md][stability].

## Standards

None as a wire format. `cenc::CencScheme` names the four protection schemes (`cenc`, `cens`, `cbc1`, `cbcs`) that the `schm` box of ISO/IEC 14496-12:2026 §13.4.6 carries; the names only.

## Feature flags

| Feature | Default | Enables |
|---|---|---|
| `std` | yes | Forwards `std` to the optional `serde` dependency; adds `Instant::from_instant`. |
| `serde` | no | `serde::Serialize` on `CencScheme`, `Reserved` and `Timescale`. |

The crate is `#![no_std]` + `alloc` on every target and forbids `unsafe`. It is not in the CI bare-metal build list (`.github/workflows/ci.yml`), so that is not machine-proven.

## Related crates

Every format crate in the [workspace](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md) depends on this one. Dependencies: only the optional `serde`.

## MSRV

Rust 1.95.0, shared by the workspace.

## Licence

MIT OR Apache-2.0, at your option.

[modules]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/docs/MODULES.md
[stability]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/docs/STABILITY.md
