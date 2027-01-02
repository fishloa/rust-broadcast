# dvr-runtime: the reader: catch-up planning

[dvr-runtime README][crate-readme] · [docs.rs](https://docs.rs/dvr-runtime) · Other pages: [format][format] · [fs][fs] · [writer][writer]

`read::parse_period_playlist` reads one period with the torn-line rule and
typed validation, and `read::merge` combines the archive with the live
window's still-unarchived tail into one ascending sequence, marking every
sequence jump discontinuous; `read::window` cuts that to the trailing DVR
window and `read::checked_range` verifies a recorded byte range against the
media file. `read::ArchiveScan` is one pass over every period: its
`unreadable` periods, and its `SeqConflict`s where a restarted run claimed an
archived sequence (the earlier period's record wins). `recover` rescans an
fMP4 period's init and fragment spans when a playlist is lost.

Periods that cannot be read are a typed error, never an empty archive: a
route that cannot list its archive or cannot read a period playlist must not
number itself from `0` over it.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/README.md
[format]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FORMAT.md
[fs]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FS.md
[writer]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/WRITER.md
