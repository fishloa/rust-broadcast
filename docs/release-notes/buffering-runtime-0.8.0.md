# buffering-runtime 0.8.0

_Released 2026-12-30._

For the buffering controller that decides when a stream starts and how far it buffers, and for the pacers that decide when a sender releases each packet. Low bit rate streams that arrive in bursts and streams whose PCRs pause now start and keep playing, a stale first timestamp no longer becomes the origin, and a jump without PCRs is no longer missed while a track is waited for. The pacer no longer needs a clock type of the caller's: **code that builds `PacerCore` or `RtpSendPacer` must change** (see Upgrading). `BufferController` and `PcrPacer` keep their interfaces.

## Behaviour changes

- A source whose PCRs are more than `jitter.discontinuity` apart plays when it arrives in bursts: a step of at most twice the smaller of the last two is taken as clock spacing, not a jump (#5245). `BufferController::on_chunk` now asks for every PCR of a chunk, not only the last.
- A stale or corrupt first media end no longer becomes the fill origin: a first end more than `granularity_hold` from the PCR gives way to its track's first end near it. A PCR restart from 7200 s to 0 followed by one late PES paused playout for about an hour; now about 360 ms (#5215).
- A track that ended gives its slot back at `max_tracks`; a source that keeps changing track ids is no longer starved at the 17th (#5215).
- The target falls again when the PCRs stop, following the stall memory's decay (#5215).
- A jump of a stream without PCRs is no longer missed while a registered track is waited for, or while the followed track has reported once (#5254).
- The pacer's step limit `pcr_step_max` is exact on the PCR clock too. It was rounded down to whole microseconds; a limit with a fraction of a microsecond now accepts steps up to 26 ticks (1 µs) further. Every preset is whole microseconds and behaves as before.
- A drift or latency correction that would move the anchor before time zero is applied in full. It used to stop at zero, which lost part of the correction for a stream that started within the correction's size of zero (0.09 ms in the case found).
- The pacer no longer misjudges a distance of more than half a clock wrap, which only a step limit of hours can reach: the old code held a packet 40 000 s for a timestamp hours ahead; the new code re-anchors.

## Upgrading

The pacer's two clocks (PCR and RTP) are now a value, not a type, and a timestamp is unwrapped once where it is read. `Pcr27`, `Rtp<HZ>` and the `MediaClock` trait are gone, `PacerCore` and `RtpSendPacer` lose their clock parameter, and the clock rate is a `Timescale`, so a zero rate cannot be built. `PcrPacer`, `BufferController` and the pacer's configuration presets are unchanged.

```rust
// before
let core = PacerCore::<Pcr27>::new(config)?;
let core = PacerCore::<Rtp<90_000>>::new(config)?;
let pacer = RtpSendPacer::<P, 90_000>::new(core_config, spread)?;
let reading = Reading::rtp(ts, 90_000, now);
config.validate_for_clock(90_000, 1 << 32)?;

// after
let core = PacerCore::new(config, PacerClock::PCR)?;
let core = PacerCore::new(config, PacerClock::rtp(RTP_DEFAULT_CLOCK_RATE))?;
let pacer = RtpSendPacer::<P>::new(core_config, spread, RTP_DEFAULT_CLOCK_RATE)?;
let reading = Reading::rtp(ts, RTP_DEFAULT_CLOCK_RATE, now);
config.validate_for_clock(PacerClock::rtp(RTP_DEFAULT_CLOCK_RATE))?;
```

- `RTP_DEFAULT_CLOCK_RATE` is a `Timescale` (it was a `u32`); for another rate use `Timescale::new` (returns `None` for zero) or the `timescale!` macro of `broadcast-core`.
- `Reading::rtp` takes a `Timescale`, and `Reading::rtp_reading` returns one.
- `ConfigField::RtpClockRate` is removed: a zero rate is no longer possible.
- `PacerConfig::validate_for_clock` takes the `PacerClock`.
- `rtsp-runtime` 0.17 builds on this version; move the two together.

---

Published from tag `buffering-runtime-v0.8.0`.
