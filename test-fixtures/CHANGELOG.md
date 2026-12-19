# Changelog

All notable changes to `test-fixtures` are documented here. This crate is a
private workspace helper and is never published.

## [Unreleased]

### Added

- `process::spawn_group`, `process::kill_group` and `process::spawn_raw`: `spawn_group` runs a tool in its own process group (so a kill - or `KillOnDrop::drop` - reaches shell grandchildren) under a parent-death watchdog (`PR_SET_PDEATHSIG` on Linux, a per-binary `/bin/sh` watcher process in macOS that kills every still-live group when the test process's pipe closes); `process::output_bounded` now spawns through it too, captures each call's output to its own files and kills the group on overrun (#4874).
- `process::spawn_tied_to_parent` starts a long-lived external process under a stdin-EOF watchdog that kills it when the test process exits for any reason, including nextest SIGKILL (#4812).
- `process::free_udp_port_pair` and `UdpPortPair`: an even loopback UDP port and `port + 1`, both bound (and held by the guard) so an RTP test's RTCP port stays reserved for the test's life (`take_data`, `take_rtcp`, `into_sockets`, `release_data`) (#5018).
