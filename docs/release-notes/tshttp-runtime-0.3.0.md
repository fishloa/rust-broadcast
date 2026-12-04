# tshttp-runtime 0.3.0

`tshttp-runtime` moved to `broadcast-client` as its TS-over-HTTP source, configured through `broadcast_client::Session` and `broadcast_client::TsHttpConfig`. The old crates.io page gave no hint of the move, so this final tombstone release exists to point readers at the new home; the crate now contains documentation only, with no dependencies or code. Migrate by adding `broadcast-client`, choosing `SourceKind::TsHttp` and supplying the caller-owned configuration there.

Version 0.2.0 was published and later yanked ([its note](./tshttp-runtime-0.2.0.md)), and crates.io never reuses a version, so the tombstone is 0.3.0.

## Migration

```rust,ignore
// Before (tshttp-runtime 0.1):
use tshttp_runtime::{TsHttpClient, TsHttpPolicy};
let client = TsHttpClient::new(config, policy, now);

// After (broadcast-client):
use broadcast_client::{Config, SourceKind, TsHttpConfig};
let mut config = Config::new(SourceKind::TsHttp, now);
config.ts_http = TsHttpConfig::new(/* caller-owned bounds */);
```

See the [broadcast-client documentation](https://docs.rs/broadcast-client/latest/broadcast_client/) and the [full changelog](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/tshttp-runtime/CHANGELOG.md), which carries the history of the absorbed crate.
