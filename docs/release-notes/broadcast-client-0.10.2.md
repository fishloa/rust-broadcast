# broadcast-client 0.10.2

_Released 2026-12-17._

### Security

- **Security, through `srt-runtime` 0.14.1:** an encrypted `srt://` source runs `srt-runtime`'s `CallerLink`, which shared three key-refresh defects with every `Link`. When the peer confirmed a refreshed key late, the next refresh could install a new key under the parity the link was still sending with, so later packets were encrypted under a key the peer did not hold (#5008); a refresh that could not be announced switched to a parity with no key and sent the following packets in cleartext (#4998); and reconnect attempts of one session, or links built from one refresh seed, could repeat a refreshed key and so the AES-CTR keystream (#4935, #4988). This source always handed its passphrase to the link, so it was not exposed to the empty-passphrase KEK defect of the `srt-runtime` tokio driver. No configuration changes; upgrading pulls in the fixed runtime.

### Changed

- Technically breaking: The `srt://` source builds its encryption from srt-runtime's new `CryptoConfig::new(passphrase, KeySeed)`: the configured `entropy_seed` is the key seed, and each attempt's Salt and SEK are derived from it and a per-attempt nonce. A seed shorter than `srt_runtime::key_schedule::MIN_SEED_LEN` now fails the connection with `SeedTooShort` (the seed type already guarantees the length, so no valid configuration changes behaviour) (#4973).
- The `srt://` source passes its configured key length explicitly to the runtime's passphrase builder and propagates a rejected empty passphrase or caller-link connect failure through the session's close path (#4956).
- The `srt://` source reports a rejected caller link (a too-short entropy seed) through the session's close path with the typed reason instead of silently skipping the connection (#4935).
- HLS errors report an unsupported `KEYFORMAT` through `broadcast_hls::Error::UnsupportedKeyFormat`, whose `keyformat` is now an `Arc<str>` shared across affected segments (#4938).

### Added

- The DASH source plays Alternative MPD events (ISO/IEC 23009-1:2026 5.16) through `dash-runtime`, fetching the alternative MPDs it asks for; reports non-linear playback selections and supplementary video Preselections (Annex L, 5.8.5.16) once each as `UnsupportedFeature` (`nonlinear_playback`, `supplementary_video`); forwards the DASH client's decode-only lead-in as the new `Event::PresentFrom`; and `Session::set_cmcd_session`/`set_cmcd_values` feed the CMCD the DASH requests carry (Annex K.3.7) (#4605).
- The RTMP play client states the Enhanced RTMP codecs the FLV demuxer reads, `Multitrack` and `ModEx` in `connect` (`transmux::flv_reader_caps`), so a server that gates E-RTMP tracks on the reader (mediamtx) serves them: a multitrack Opus track pulled from mediamtx reaches the demuxer (#4534).
- The DASH source sends the Annex I request headers `dash-runtime` attaches to MPD, imported-MPD, init, index and segment requests, and answers `FetchImportedMpd` through `on_imported_mpd_with` and `on_imported_mpd_failure` (#4601, #4603).

---

Published from tag `broadcast-client-v0.10.2`.
