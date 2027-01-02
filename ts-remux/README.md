# ts-remux

[![crates.io](https://img.shields.io/crates/v/ts-remux.svg)](https://crates.io/crates/ts-remux)
[![docs.rs](https://img.shields.io/docsrs/ts-remux)](https://docs.rs/ts-remux)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Combines several MPEG-2 transport streams (single or multi-programme) into one constant-bitrate multi-programme stream: PIDs are remapped, the PAT, PMT, CAT and SDT are rebuilt, and every PCR is recomputed for its position in the output.

```toml
[dependencies]
ts-remux = { version = "0.2", default-features = false }
broadcast-core = "0.1"
mpeg-ts = "0.12"
```

The `cli` feature (on by default) also builds the `ts-remux` command-line tool, see [docs/CLI.md][cli].

## Quick start

Remultiplex one capture to a 38 Mbit/s output with free pacing (the path is a file from this repository's `fixtures/`; use your own):

```rust
use std::fs::File;
use std::io::Read;

use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::pid::Pid;
use ts_remux::{
    Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux,
    RemuxConfig, RemuxLimits, Selection,
};

let limits = RemuxLimits::for_profile(broadcast_core::Profile::Server);
let range = PidAllocator::new(Pid::try_new(0x0100)?, Pid::try_new(0x1EFF)?)?;
let bitrate = Bitrate::bps(38_000_000).expect("within the slot clock");
let config = RemuxConfig::new(0x0001, bitrate, Pacing::Free, range, limits);
let mut remux = Remux::new(config)?;
remux.add_input(InputId::new(0), InputConfig::new(Selection::All, Overflow::Backpressure))?;

let mut file = File::open("../fixtures/ts/h264-aac-40s.ts")?;
let mut chunk = vec![0u8; 64 * 188];
let mut fed = 0usize;
let mut output = Vec::new();
loop {
    while let Some(out) = remux.poll() {
        if let Out::Packets { bytes, .. } = out {
            output.extend_from_slice(&bytes);
        }
    }
    if remux.starving().next().is_none() {
        break;
    }
    let read = file.read(&mut chunk)?;
    let whole = read - read % 188;
    if whole == 0 || fed >= 4000 * 188 {
        remux.finish_input(InputId::new(0));
    } else {
        remux.feed(Fed { input: InputId::new(0), bytes: &chunk[..whole] }, Instant::ZERO)?;
        fed += whole;
    }
}
remux.finish()?;
while let Some(out) = remux.poll() {
    if let Out::Packets { bytes, .. } = out {
        output.extend_from_slice(&bytes);
    }
}
assert!(!output.is_empty() && output.chunks_exact(188).all(|p| p[0] == 0x47));
# Ok::<(), Box<dyn std::error::Error>>(())
```

`Remux` is a sans-IO `Stage`: feed it whole 188-byte packets tagged with an `InputId`, poll it for output. It opens no file, owns no socket and reads no clock; the caller passes the time and every bound (`RemuxLimits`).

## What it does

- Selects programmes per input, maps PIDs and programme numbers injectively (an input PID is kept when free), and rewrites every PID a descriptor carries.
- Regenerates PAT, PMT, CAT and SDT; forwards EIT actual with identities rewritten and the CRC resealed; takes TDT and TOT from one nominated input.
- Passes scrambled programmes through untouched and remaps their ECM and EMM PIDs.
- Places packets on an exact constant-bitrate slot grid padded with null packets, and recomputes each PCR from its slot.
- Keeps continuity counters as the input had them, so a loss stays visible.
- Applies the caller's overload policy per input (`Backpressure`, `DropNewest`, `DisconnectInput`; no default); every drop or repair is a typed `Damage`.

Each item in detail: [docs/BEHAVIOUR.md][behaviour]. Pacing and queue sizes: [docs/LIMITS-AND-PACING.md][limits_and_pacing].

## What it does not do

- No input clock recovery, statistical multiplexing or seamless input switching.
- No T-STD verification and no PCR-only packets to repair a long PCR interval (`Event::PcrIntervalExceeded` reports it).
- No NIT, BAT or EIT-other synthesis; no T2-MI, 204-byte or M2TS output; DVB tables only.
- The library computes exact PCR values and due times; keeping each packet at its slot time on the wire is the caller's job.

Full list: [docs/GAPS.md][gaps].

## Standards

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Merge inputs into one constant-bitrate stream: PCR recomputed from the output slot (§2.4.2.2, §2.4.2.3), packets and adaptation fields (§2.4.3), continuity counters kept as the input had them (§2.4.3.3) | convert | T-STD verification; PCR-only packets to repair a long PCR interval (reported as `Event::PcrIntervalExceeded`) |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | PAT, PMT and CAT regenerated with every PID a descriptor carries remapped (§2.4.4); PCR repetition reported against §2.7.2 | convert | none known (not compared with the text) |
| ETSI EN 300 468 (edition not recorded) | SDT actual regenerated, EIT actual (present/following and schedule) forwarded with identities rewritten and the CRC resealed, section repetition (§5.1.4, §5.2.3, §5.2.4) | convert | NIT, BAT and EIT other are dropped and reported, not rebuilt; a later input with another `original_network_id` is reported, not rewritten in the SDT |
| ETSI TS 101 154 (edition not recorded) | The 100 ms PCR repetition limit (§4.1.5) as the reporting threshold, PSI repetition (§4.1.7) | check | Enforcement: a breach is reported, not repaired |
| ETSI TR 101 290 V1.4.1 | The PCR step rule of indicator 2.3b, used to find input discontinuities | check | The other indicators: crate `dvb-conformance` |

By design: no input clock recovery, statistical multiplexing or seamless input switching; DVB tables only; no T2-MI, 204-byte or M2TS output. Keeping each packet at its slot time on the wire is the caller's job.

How the output is checked: [docs/VERIFICATION.md][verification].

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | `std` on dependencies; without it the library is `no_std` + `alloc` | yes |
| `cli` | yes | The `ts-remux` binary (`clap`) | implies `std` |

## Related crates

Depends on `broadcast-core`, `broadcast-common`, `mpeg-ts` and `dvb-si`. Conformance of the output is measured with `dvb-conformance`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. In the CI bare-metal (`no_std`) build list.

## Licence

MIT OR Apache-2.0, at your option.

[behaviour]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/BEHAVIOUR.md
[cli]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/CLI.md
[gaps]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/GAPS.md
[limits_and_pacing]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/LIMITS-AND-PACING.md
[verification]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/VERIFICATION.md
