# ts-remux: the command-line tool

[ts-remux README][crate-readme] · [docs.rs](https://docs.rs/ts-remux) · Other pages: [behaviour][behaviour] · [gaps][gaps] · [limits and pacing][limits_and_pacing] · [verification][verification]

`cargo run -p ts-remux -- --output mux.ts --bitrate 38000000 --transport-stream-id 1 --input 0=a.ts --input 1=b.ts --select 1:257`
(feature `cli`, on by default). Flags: `--input ID=PATH` (repeatable), `--select ID:PROGRAMME,...`, `--pid-map ID:FROM=TO`, `--programme-map ID:FROM=TO`,
`--overflow ID=POLICY`, `--time-source ID`, `--queue-packets N`, `--original-network-id`, `--trace`. The numbers the library leaves to the caller are this binary's
documented constants; files are read in 1 MiB chunks and never whole.

[behaviour]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/BEHAVIOUR.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md
[gaps]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/GAPS.md
[limits_and_pacing]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/LIMITS-AND-PACING.md
[verification]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/VERIFICATION.md
