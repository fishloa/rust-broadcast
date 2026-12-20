# multimux 0.24.1

_Released 2026-12-20._

## Security

**A token in a malformed URL could reach a log.** `redact_url` replaces a URL's query with `?<redacted>` and drops its fragment, but only for a URL the `url` parser accepted. A URL the parser rejected fell back to a text path that did not redact the query, so a credential in such a URL (for example `?token=...`) could be logged as written. The query is now redacted and the fragment dropped on that path too (#4955, #5100).

Upgrade if your routes can carry a URL with a query token and your logs leave a trusted boundary. No configuration changes.

## Changes

- Internal: the config validators are split into named phases and share one error constructor (#4574, #5096). What is accepted does not change. The four bounded-timeout checks (`concurrency_queue`, `idle_write_timeout`, `h2_idle_timeout`, `signalling_read_timeout`) now share the common check, so their rejection message names the bound and the value given.

## Upgrading

Nothing to do. `multimux-cli` needs no release: `^0.24` resolves to this version.

---

Published from tag `multimux-v0.24.1`.
