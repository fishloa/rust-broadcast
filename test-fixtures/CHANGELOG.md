# Changelog

All notable changes to `test-fixtures` are documented here. This crate is a
private workspace helper and is never published.

## [Unreleased]

### Added

- `process::spawn_tied_to_parent` starts a long-lived external process under a stdin-EOF watchdog that kills it when the test process exits for any reason, including nextest SIGKILL (#4812).
