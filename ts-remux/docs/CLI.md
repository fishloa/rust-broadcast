# ts-remux: the command-line tool

Part of the [ts-remux README](https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md).

`cargo run -p ts-remux -- --output mux.ts --bitrate 38000000 --transport-stream-id 1 --input 0=a.ts --input 1=b.ts --select 1:257`
(feature `cli`, on by default). Flags: `--input ID=PATH` (repeatable), `--select ID:PROGRAMME,...`, `--pid-map ID:FROM=TO`, `--programme-map ID:FROM=TO`,
`--overflow ID=POLICY`, `--time-source ID`, `--queue-packets N`, `--original-network-id`, `--trace`. The numbers the library leaves to the caller are this binary's
documented constants; files are read in 1 MiB chunks and never whole.

