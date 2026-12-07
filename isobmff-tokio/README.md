# isobmff-tokio

Async (tokio) driver over the [`isobmff`](../isobmff) sans-IO MP4 reader.

`isobmff::Reader` asks for structure byte ranges and yields descriptors; this
crate answers those demands over an `AsyncRead + AsyncSeek` source and hands
back `DriverStep::{Tracks, Metadata, Fragment, Sample, Damage, Done}`. Sample
bytes are fetched one at a time with `read_sample`, so no whole file and no
media payload is held. It reuses the blocking driver's buffer-sizing helpers
and `DriverError`, so the two drivers cannot drift.

## Example

```rust,no_run
use isobmff::driver::DriverStep;
use isobmff::{Limits, ReaderConfig};
use isobmff_tokio::AsyncFileReader;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = tokio::fs::File::open("movie.mp4").await?;
    // Every cap is the application's to choose; the library has no defaults.
    let limits = Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_depth(16)
        .with_max_moov_bytes(256 << 20)
        .with_max_samples_per_track(50_000_000)
        .with_max_sample_bytes(64 << 20)
        .with_max_fragment_bytes(64 << 20)
        .with_max_metadata_item_bytes(16 << 20)
        .with_max_items(1 << 20)
        .with_max_properties(1 << 20)
        .with_max_references(1 << 20)
        .with_max_fragment_samples(1 << 26)
        .with_max_item_ranges(1 << 20)
        .with_max_zero_width_trun_samples(1 << 20)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(64 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 16)
        .with_max_top_level_boxes(1 << 20);
    let mut reader = AsyncFileReader::new(file, ReaderConfig::new(limits)).await?;
    loop {
        match reader.step().await? {
            DriverStep::Sample(sample) => println!("track {} at {}", sample.track, sample.decode_time),
            DriverStep::Metadata(metadata) => println!("{} tracks of metadata", metadata.tracks.len()),
            DriverStep::Damage(damage) => eprintln!("skipped content: {damage}"),
            DriverStep::Done => break,
            _ => {}
        }
    }
    Ok(())
}
```

Two runnable examples ship with the crate:

```bash
cargo run -p isobmff-tokio --example list_samples -- fixtures/mp4/progressive/av-prog.mp4
cargo run -p isobmff-tokio --example read_sample -- fixtures/mp4/progressive/av-prog.mp4
```

## Crate layout

- `AsyncFileReader` — the seekable driver: `new`, `step`, `read_sample`,
  `seek_to`, `plan`, `order` and `into_inner`. There is no forward-only form:
  the driver requires `AsyncSeek`.
- `read_up_to` — the async counterpart of the blocking driver's helper, also
  used by `read_exactly`.

## Features

No optional features. The blocking `isobmff::driver` is behind `isobmff`'s
`std` feature, which this crate always enables.
