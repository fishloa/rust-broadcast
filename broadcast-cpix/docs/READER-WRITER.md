# broadcast-cpix: reader and writer behaviour

[broadcast-cpix README][crate-readme] · [docs.rs](https://docs.rs/broadcast-cpix) · Other pages: [coverage][coverage] · [decryption][decryption] · [testing][testing]

The reader accepts UTF-8 with/without a BOM and UTF-16LE/BE with a BOM.
Every count is a caller-supplied bound; there is no `Limits::default()`.
`Profile` is re-exported from `broadcast_core`: its `Embedded`/`Server` values
are preset selectors, not CPIX spec enums, so they intentionally have no
`name()`/`Display`.

Output differences from input are deliberate: comments are dropped, attribute
order is normalised, prefixes are fixed (`cpix`, `pskc`, `enc`, `ds`), whitespace
is canonicalised, empty elements use the self-closing form, UTF-16 input is
emitted as UTF-8, and every `ds:Signature` is dropped. The writer builds only
from typed fields; it never echoes source bytes.

[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/README.md
[decryption]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/DECRYPTION.md
[testing]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/TESTING.md
