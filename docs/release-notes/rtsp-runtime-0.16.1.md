# rtsp-runtime 0.16.1

_Released 2026-12-19._

### Added

- `AsyncRtspClient` (feature `tokio`) interleaved RTP send pacing (#5019): `queue_interleaved_paced` queues one access unit in a `buffering_runtime::pacer::RtpSendPacer` without blocking and `pump_interleaved_paced` writes the packets due at `now`, returning the next deadline: each packet is fed into the write buffer and only then taken from the pacer, and a flush cancelled mid-way is completed by the next pump first, so a cancelled pump never sends a packet twice or loses one. `send_ts` is the frame's DTS on the RTP clock; a step back is refused with `Error::Pacing` (`RtpSendError::SendClockWentBack`). The pacing epoch is fixed when the client is built. The wait is the caller's: `sleep_until_pacing(deadline)` waits with `sleep_until(tokio::time::Instant::now() + wait)` on the current monotonic base, taking no client borrow so RTCP reads and keepalives keep flowing. `pacing_now()` is that clock as a `broadcast_core::stage::Instant`. An empty frame is refused with `Error::Pacing` (`buffering_runtime::pacer::RtpSendError`). The feature pulls `buffering-runtime` (the sans-IO pacer; the core needs none).

---

Published from tag `rtsp-runtime-v0.16.1`.
