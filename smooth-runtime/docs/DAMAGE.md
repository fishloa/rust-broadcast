# smooth-runtime: damage reports

[smooth-runtime README][crate-readme] · [docs.rs](https://docs.rs/smooth-runtime) · Other pages: [origin][origin]

Every drop reaches the caller as `client::Output::Damage`, beside the
`Output::Dropped`/`Output::Discontinuity` it already produced, and
`SmoothClientConfig::damage_policy` decides whether a report also ends the
session (`SmoothError::Damage`).

Reported: a manifest that failed to fetch or parse (and will be retried), a
fragment skipped after its retries, an unresolvable fragment URL, a stream that
vanished from the refreshed manifest, a stream skipped because it is neither
video nor audio or has no quality level, the streams left out over a limit, a stream timeline that could not be
enumerated on a refresh, and a track that could not be set up. A fragment whose
demux damage was already reported is not reported twice.

What stays fatal: `<Protection>` (content this crate does not decrypt) and a
manifest with no usable video or audio stream.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/smooth-runtime/README.md
[origin]: https://github.com/fishloa/rust-broadcast/blob/main/smooth-runtime/docs/ORIGIN.md
