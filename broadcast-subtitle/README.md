# broadcast-subtitle

[![crates.io](https://img.shields.io/crates/v/broadcast-subtitle.svg)](https://crates.io/crates/broadcast-subtitle)
[![docs.rs](https://docs.rs/broadcast-subtitle/badge.svg)](https://docs.rs/broadcast-subtitle)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg)](#msrv-and-licence)

Timed subtitle events for a player: DVB bitmap subtitles (ETSI EN 300 743
V1.6.1) and teletext subtitles (ETSI EN 300 706 V1.2.1 pages carried per ETSI
EN 301 775 V1.2.1) through one vocabulary of `Show` and `Clear` events. The
signal decoding stays in `dvb-subtitle` and `dvb-vbi`; this crate picks one
service from the PMT descriptors, feeds each PES data field with its PTS to
that decoder, and returns whole page states. The
[crate-root guide](https://docs.rs/broadcast-subtitle) has the quickstart, the
event types and the spec citations.

## Install

```toml
[dependencies]
broadcast-subtitle = "0.1"
```

## What it does / what it does not

**Does.** Takes the PES data field and its 90 kHz PTS (the bytes
`StreamingTsDemux` emits as a `Data` sample), for one subtitle service chosen
from a PMT subtitling or teletext descriptor entry, and returns
`SubtitleDecoder::poll` events: `Show { pts, timeout, display, items }` with
straight-alpha DVB regions premultiplied to RGBA8, or teletext styled rows
(`dvb-vbi`'s spans); or `Clear { pts }` when a page composition lists no
region or a teletext page is empty. Best-effort: everything a decoder leaves
out is returned by `take_damage` as `broadcast_core::damage::Damage`, never
silently.

**Does not.**

- No I/O, no clock read, no demuxing: the caller hands over the PES data field
  and the PTS.
- No rendering: text layout, scaling and fonts belong to the player.
- Teletext beyond Level 1 (no X/26-X/28 enhancement packets, no DRCS, no
  navigation).
- DVB disparity (the disparity signalling segment is parsed by `dvb-subtitle`
  but not applied) and character-coded DVB objects (reported as damage).

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ETSI EN 300 743 V1.6.1 | DVB bitmap subtitles of one service as `Show` and `Clear` events: page state, epochs, regions, cumulative construction, page time out, order of delivery, depth reductions, default CLUTs and map tables (§5, §6.2, §7.2.2, §7.2.5, §8.3, §9, §10), through `dvb-subtitle`'s `decoder` module | convert | Disparity is not applied; objects coded as characters are reported as damage; without `std` progressive pixel blocks are reported as damage |
| ETSI EN 301 775 V1.2.1 §4.4.1, §4.5 | The PES data field and EBU teletext data units that carry teletext subtitles, through `dvb-vbi` | read | none known (not compared with the text) |
| ETSI EN 300 706 V1.2.1 | Level 1 teletext subtitle pages as styled rows: page termination (§7.2.1), page header (§9.3.1), spacing attributes (§12.2 Table 26), national options (§15), through `dvb-vbi`'s `PageAssembler` and `StyledRow` | convert | Level 1.5 and above: enhancement packets X/26 to X/28, DRCS, navigation |
| ETSI EN 300 468 V1.20.1 | Choosing the service: the subtitling descriptor (§6.2.41 Table 26) and teletext descriptor (§6.2.43 Table 102), magazine 0 meaning 8; the descriptor types belong to `dvb-si` | read | none known (not compared with the text) |

By design: no rendering (text layout, scaling and fonts belong to the player).

## Features

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std` and forwards `dvb-subtitle/std` (DVB progressive pixel blocks inflate through `flate2`). Off gives `no_std` + `alloc`. |

## Quick start

```rust
use broadcast_core::Profile;
use broadcast_subtitle::{SubtitleDecoder, SubtitleLimits, SubtitleSource};

// A DVB bitmap service from its PMT subtitling descriptor entry (page ids).
let source = SubtitleSource::Dvb {
    composition_page_id: 0x0001,
    ancillary_page_id: 0x0001,
};
let limits = SubtitleLimits::for_profile(Profile::Device);
let mut decoder = SubtitleDecoder::new(source, &limits);
// Each PES data field with its 90 kHz PTS (the bytes `StreamingTsDemux`
// emits as a Data sample on the subtitle PID):
let pes_data_field: &[u8] = &[0x20, 0x00, 0xFF];
decoder.push_pes(90_000, pes_data_field).expect("not full");
while let Some(event) = decoder.poll() {
    let _pts = event.pts();
}
let _damage = decoder.take_damage();
# let _ = source;
```

`SubtitleDecoder::poll` returns whole page states: `SubtitleEvent::Show { pts,
timeout, display, items }` (DVB `Item::Bitmap` rectangles at absolute
positions with premultiplied RGBA8 pixels `r' = round(r * a / 255)`; teletext
`Item::TextRow` styled rows at 720x576 with `timeout: None`) and
`SubtitleEvent::Clear { pts }`. A `Show` is emitted when a DVB display set
completes (its `end_of_display_set_segment` or the next different PTS) or a
teletext page transmission is terminated by the next header; the PTS is the
PES that completed it.

Run the examples against a real capture:

```text
cargo run -p broadcast-subtitle --example dump_events -- --input fixtures/ts/m6-single.ts --pid 0x008C
cargo run -p broadcast-subtitle --example first_show_pam -- --input fixtures/ts/tnt-5w-12732v-isi6-10s.ts --pid 0x0096 --output page.pam
```

`SubtitleSource::from_subtitling_descriptor_entry` and
`SubtitleSource::from_teletext_descriptor_entry` build the source from a
`dvb_si` descriptor entry and refuse entries that are not subtitles with
`Error::NotSubtitles`.

## Limits

`SubtitleLimits` has no `Default`: every bound is the caller's. Start from
`SubtitleLimits::for_profile(Profile)` and replace any value with its `with_*`
setter (`max_region_bytes`, `max_regions`, `max_cluts`, `max_pending_events`).
The pending-event bound is strict: after every `push_pes` or `finish` the
queue holds at most `max_pending_events` events. The check is made before any
state changes, from an upper bound the PES itself gives (a DVB push completes
at most one event; a teletext push completes one event per page header of the
target magazine it carries). A push that could exceed the bound is
back-pressure: `push_pes` returns `Error::Full` and the state is unchanged, so
after a poll the same PES gives the same events; `finish` refuses the same
way. A single PES whose own upper bound exceeds the bound returns
`Error::PesExceedsPendingBound { events, limit }` even into an empty queue:
raise `max_pending_events` and push the same PES again.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
