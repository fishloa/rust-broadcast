# dvr-runtime: the writer: a plan, not a file

[dvr-runtime README][crate-readme] · [docs.rs](https://docs.rs/dvr-runtime) · Other pages: [format][format] · [fs][fs] · [reader][reader]

`ArchiveWriter` turns each decision into an ordered `Plan` of `StoreOp`s. The
host executes it and calls `complete(PlanOutcome)`; only a `Done` commits
state. A failed roll therefore leaves the recorder unchanged, and a partial
write resynchronises its offset from the length the store reports, and
`last_input_consumed` tells the host whether the failed input still needs
retrying or was repaired in place. The whole roll/retention state machine is
testable without a disk.

A period rolls on: the first segment; a sequence gap; a segment longer than
the playlist's target duration; the per-period byte budget; a playlist that
would exceed the HLS size bound; an fMP4 init change; the configured period
duration on the caller's monotonic clock; and a programme transition. A
period opened by any of those rolls repeats the current programme's
`EXT-X-DATERANGE` on its first segment, so the programme is findable on every
period it covers.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/README.md
[format]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FORMAT.md
[fs]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FS.md
[reader]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/READER.md
