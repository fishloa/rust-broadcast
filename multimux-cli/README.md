# multimux-cli

[![crates.io](https://img.shields.io/crates/v/multimux-cli.svg)](https://crates.io/crates/multimux-cli)

**Superseded: install `multimux` instead.**

```bash
cargo install multimux
```

The `multimux` program lives in the [`multimux`](https://crates.io/crates/multimux) crate (its `cli` feature, on by default along with `tls`, `whip` and `whep`). This crate stays as a thin wrapper that builds the same program with the same features, so that an update of `multimux-cli` keeps working. It holds no code of its own. Usage, flags and examples: [the program's guide](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PROGRAM.md).

## Both installed

Cargo will not overwrite the binary of another package. Installing one while the other is present stops with:

```text
error: binary `multimux` already exists in destination as part of `multimux-cli v0.23.0`
Add --force to overwrite
```

Remove the old one first: `cargo uninstall multimux-cli && cargo install multimux`.

## Feature flags

| Feature | Default | Passes on to `multimux` |
|---|---|---|
| `tls` | yes | `rtsps://` sources and push targets |
| `whip` | yes | the `whip` input |
| `whep` | yes | the `whep` output |

`--no-default-features` gives a smaller program without WebRTC and TLS; a configuration that needs a missing feature is refused at start with a message naming it.

## Spec citations

None of its own; see [`multimux`](https://docs.rs/multimux).
