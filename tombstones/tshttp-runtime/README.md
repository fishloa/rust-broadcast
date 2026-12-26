# tshttp-runtime (deprecated)

`tshttp-runtime` moved to `broadcast-client` as the TS-over-HTTP source of [`broadcast_client::Session`](https://docs.rs/broadcast-client/latest/broadcast_client/session/struct.Session.html). The crate was absorbed in the same wave; its crates.io page gave no hint of the move, so this 0.2.0 release is a tombstone with documentation only and no dependencies or code.

Migrate by configuring `broadcast-client` with `SourceKind::TsHttp`:

```rust,ignore
// Before (tshttp-runtime 0.1):
use tshttp_runtime::{TsHttpClient, TsHttpPolicy};
let client = TsHttpClient::new(config, policy, now);

// After (broadcast-client):
use broadcast_client::{Config, SourceKind, TsHttpConfig};
let mut config = Config::new(SourceKind::TsHttp, now);
config.ts_http = TsHttpConfig::new(/* caller-owned bounds */);
```

See the [broadcast-client documentation](https://docs.rs/broadcast-client/latest/broadcast_client/) and the [version 0.3.0 release note](https://github.com/fishloa/rust-broadcast/blob/main/docs/release-notes/tshttp-runtime-0.3.0.md). The earlier changelog is in [CHANGELOG.md](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/tshttp-runtime/CHANGELOG.md).
