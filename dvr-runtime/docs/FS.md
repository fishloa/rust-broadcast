# dvr-runtime: the `fs` adapter

[dvr-runtime README][crate-readme] · [docs.rs](https://docs.rs/dvr-runtime) · Other pages: [format][format] · [reader][reader] · [writer][writer]

`fs::FsRecorder` executes the writer's plans on `std::fs` and is the only
driver of the writer: `poll(now, now_wall)` passes monotonic time and the wall
clock, and takes the fMP4 inits and the EIT bytes the ingest side queued on its
`RecorderFeed` (no I/O there, so an async task can feed it while a poll
writes). `fs::RecorderSlot` owns one archive's recorder through its life: it
takes the directory's exclusive `.lock` on a poll, backs off by the caller's
`LockRetry` while another recorder holds it (pinning nothing on the Trunk
meanwhile), finishes with final polls and an `#EXT-X-ENDLIST`, and hands the
lock to the next run of the same archive without releasing it.
`fs::enforce_retention` prunes an archive no recorder writes any more.
`fs::FsArchive` is the read half with its own parsed-playlist cache, bounded
by the caller's `CacheLimits`, and a small index entry for every period, so a
segment lookup reads at most one playlist however long the archive is. It
lists the directory again only when that changed.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/README.md
[format]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FORMAT.md
[reader]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/READER.md
[writer]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/WRITER.md
