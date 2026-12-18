# Changelog

All notable changes to `test-fixtures` are documented here. This crate is a
private workspace helper and is never published.

## [Unreleased]

### Added

- `process::spawn_tied_to_parent` starts a long-lived external process under a stdin-EOF watchdog that kills it when the test process exits for any reason, including nextest SIGKILL (#4812).
- `process::free_udp_port_pair` and `UdpPortPair`: an even loopback UDP port and `port + 1`, both bound (and held by the guard) so an RTP test's RTCP port stays reserved for the test's life (`take_data`, `take_rtcp`, `into_sockets`, `release_data`) (#5018).
