# ts-remux: behaviour in detail

[ts-remux README][crate-readme] · [docs.rs](https://docs.rs/ts-remux) · Other pages: [cli][cli] · [gaps][gaps] · [limits and pacing][limits_and_pacing] · [verification][verification]

- **Programme selection** per input: every programme, or a list of `program_number`s.
- **An injective PID map**: an input PID is kept when it is free on the output, otherwise it is allocated from the caller's
  range; caller overrides win; the reserved SI PIDs and the null PID are never handed out. A PID shared by two
  programmes of one input maps once. Programme numbers follow the same rule.
- **PAT, PMT, CAT and SDT regenerated** through `dvb-si`'s builders and `SiMux`: the PMT's `PCR_PID`, every `elementary_PID` and every
  PID a descriptor carries are rewritten through the descriptor's typed form (`CA_descriptor`, CP, `xait_pid`,
  virtual-segmentation `boundary_PID`, Dolby Vision `dependency_pid`); the China caption and AVS3 library descriptors have no
  scope a stream states, so they pass through and are reported. The CAT is the union of the inputs' CA descriptors with the EMM PIDs remapped.
- **EIT actual** (present/following and schedule) is forwarded for the selected services with `service_id`, `transport_stream_id`
  and `original_network_id` rewritten and the CRC resealed. EIT other, BAT, SDT other, NIT (unless you supply one), RST, ST, DIT, SIT
  and TSDT are dropped and reported. **TDT/TOT** come verbatim from one input you nominate.
- **Scrambled programmes** pass through untouched (`transport_scrambling_control` and payload are never read);
  ECM and EMM PIDs are remapped like any other PID.
- **Constant bitrate**: slot `n` starts at the exact rational `n * 1504 * 27e6 / bitrate` ticks of the 27 MHz clock, so there is no drift;
  null packets fill the unused slots.
- **PCR recomputed from the slot**: a PCR packet leaving in slot `s` carries `slot_pcr(s) + K`, where `slot_pcr` is the slot start plus
  the byte offset of the last bit of `program_clock_reference_base` (byte 10; H.222.0 clause 2.4.2.3) and `K` is a constant per PCR PID, fixed at
  its first emission and fixed again, with `discontinuity_indicator` set, after a flagged discontinuity, a confirmed unflagged jump or `restart_input`.
  The 33-bit and 27 MHz arithmetic is `broadcast_common::clock33`'s.
- **Continuity counters keep the input's structure**: a loss stays visible downstream, a legal duplicate stays a duplicate, and the counter is renumbered only
  across a restart seam.
- **Overload is the caller's choice, per input, with no default**: `Backpressure` (the feed is refused and nothing is lost), `DropNewest` (a PCR packet evicts the
  newest non-PCR packet instead of being dropped) or `DisconnectInput`. Every drop, limit hit and repair is a typed
  `broadcast_core::damage::Damage`; state changes are `Event`s.

[cli]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/CLI.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md
[gaps]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/GAPS.md
[limits_and_pacing]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/LIMITS-AND-PACING.md
[verification]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/VERIFICATION.md
