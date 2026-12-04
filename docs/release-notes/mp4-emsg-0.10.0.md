# mp4-emsg 0.10.0

`mp4-emsg` moved to `isobmff` as `isobmff::emsg` when the ISO BMFF box layer was consolidated (#4084). The old crates.io page gave no hint of the move, so this final tombstone release exists to point readers at the new home; the crate now contains documentation only, with no dependencies or code. Migrate by adding `isobmff` and replacing `mp4_emsg::EmsgBox` with `isobmff::emsg::EmsgBox`.

## Migration

```rust,ignore
// Before (mp4-emsg 0.9):
use mp4_emsg::EmsgBox;
let emsg = EmsgBox::parse(bytes)?;

// After (isobmff):
use isobmff::emsg::EmsgBox;
let emsg = EmsgBox::parse(bytes)?;
```

See the [isobmff documentation](https://docs.rs/isobmff/latest/isobmff/emsg/) and the [full changelog](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/mp4-emsg/CHANGELOG.md), which carries the history of the absorbed crate.
