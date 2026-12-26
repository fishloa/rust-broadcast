# Getting started as a library

You need Rust 1.95.0 or later. This page builds one small program: it prints the
names of the TV services in a recorded transport stream.

## 1. Make a project

```console
$ cargo new services && cd services
```

Add three crates to `Cargo.toml`:

```toml
[dependencies]
broadcast-core = "0.1"
dvb-si = "17"
mpeg-ts = "0.12"
```

`mpeg-ts` cuts the file into packets, `dvb-si` puts the packets together into
tables, and `broadcast-core` holds what all crates share.

## 2. Write the program

`src/main.rs`, complete:

```rust,no_run
use std::fs::File;
use std::num::NonZeroUsize;

use broadcast_core::Profile;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::AnyTableSection;
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::ResyncConfig;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: services <file.ts>")?;
    let read_size = NonZeroUsize::new(64 * 1024).ok_or("read size is zero")?;
    let packets = PacketReader::new(File::open(path)?, read_size, ResyncConfig::standard());

    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(Profile::Device));
    for packet in packets {
        for event in demux.feed(&packet?) {
            let Ok(AnyTableSection::SdtSection(sdt)) = event.table_section() else {
                continue;
            };
            for service in &sdt.services {
                for descriptor in service.descriptors.iter().flatten() {
                    if let AnyDescriptor::Service(found) = descriptor {
                        println!("{}  {}", service.service_id, found.service_name.decode());
                    }
                }
            }
        }
    }
    Ok(())
}
```

What happens here:

- `PacketReader` reads the file in pieces and finds the packet boundaries, even
  if the recording starts in the middle of a packet.
- `SiDemux` takes one packet at a time and gives you a table only when it
  changed. `Profile::Device` picks its limits: how much it may hold in memory.
- `event.table_section()` parses the table. `AnyTableSection` has a variant for
  every table type; this program wants the SDT, the Service Description Table.
- `decode()` turns the DVB text encoding into a Rust string.

## 3. Run it

Any recording will do. This one is ten seconds of French terrestrial TV:

```console
$ curl -LO https://raw.githubusercontent.com/fishloa/rust-broadcast/main/fixtures/ts/tnt-5w-12732v-isi6-10s.ts
$ cargo run -- tnt-5w-12732v-isi6-10s.ts
1537  TF1
1542  TMC
1544  TFX
1545  LCP
1546  LCI
```

## Building instead of reading

Every type you can parse you can also build. This makes the first table of a
transport stream, the PAT (Program Association Table), and reads it back. The
checksum is written for you.

```rust
use broadcast_core::{Parse, Serialize};
use dvb_si::tables::pat::{PatEntry, PatSection};
use mpeg_ts::pid::Pid;

let transport_stream_id = 1;
let version = 0;
let is_current = true;
let (section, last_section) = (0, 0);
let programmes = vec![PatEntry::new(1, Pid::from_const(0x0100))];
let pat = PatSection::new(
    transport_stream_id,
    version,
    is_current,
    section,
    last_section,
    programmes,
);

let mut bytes = vec![0u8; pat.serialized_len()];
pat.serialize_into(&mut bytes).unwrap();
assert_eq!(PatSection::parse(&bytes).unwrap(), pat);
```

## Where to go next

- [WHAT-TO-USE.md](WHAT-TO-USE.md): find the crate for your task.
- [PROTOCOLS.md](PROTOCOLS.md): network protocols, clients and servers.
- [ARCHITECTURE.md](ARCHITECTURE.md): how the crates fit together, and why the
  engines open no sockets.
- The documentation of each crate on docs.rs starts with a short example and a
  list "How do I...". Most crates have runnable programs under `examples/`.
- Small devices: many crates build without the standard library. Turn the
  default features off; the `no_std` column in
  [CRATES.md](CRATES.md#overview) shows which are checked in CI.
