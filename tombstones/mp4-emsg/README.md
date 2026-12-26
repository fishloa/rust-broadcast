# mp4-emsg (deprecated)

`mp4-emsg` moved to `isobmff` as [`isobmff::emsg`](https://docs.rs/isobmff/latest/isobmff/emsg/). The crate was absorbed by #4084; its crates.io page gave no hint of the move, so this 0.10.0 release is a tombstone with documentation only and no dependencies or code.

Migrate by depending on `isobmff` and changing imports:

```rust,ignore
// Before (mp4-emsg 0.9):
use mp4_emsg::EmsgBox;
let emsg = EmsgBox::parse(bytes)?;

// After (isobmff):
use isobmff::emsg::EmsgBox;
let emsg = EmsgBox::parse(bytes)?;
```

See the [isobmff documentation](https://docs.rs/isobmff/latest/isobmff/) and the [version 0.10.0 release note](https://github.com/fishloa/rust-broadcast/blob/main/docs/release-notes/mp4-emsg-0.10.0.md). The earlier changelog is in [CHANGELOG.md](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/mp4-emsg/CHANGELOG.md).
