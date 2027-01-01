# ts-remux: how the output is verified

[ts-remux README][crate-readme] · [docs.rs](https://docs.rs/ts-remux) · Other pages: [behaviour][behaviour] · [cli][cli] · [gaps][gaps] · [limits and pacing][limits_and_pacing]

Real captures only: two SPTS with every PID, programme number and `transport_stream_id` in common become one MPTS; a five-programme MPTS with five independent PCR clocks
is cut to two programmes; a scrambled DVB-S capture (ECM in the ES loops, EMM in the CAT) keeps its payload and scrambling bits with ECM and EMM remapped; flagged and unflagged PCR
discontinuities, a PCR wrap and a legal duplicate. For every selected PID the payload bytes are identical in and out; the output has zero TR 101 290 priority-1 errors
and zero PCR repetition or discontinuity errors through `dvb-conformance`, and each PCR is `slot_pcr + K` exactly. The independent oracle is TSDuck (`tsanalyze --normalized`):
services, PIDs, `unreferencedpids=0`, `duplicated=0`, `pcrleap=0` and a measured bitrate within 1% of the stated one; those tests skip loudly when TSDuck is absent
(`REQUIRE_TSDUCK=1` makes the absence a failure). A 120 s fuzz of the stage and a soak over generated multi-gigabyte inputs (`RUST_BROADCAST_SOAK=1`) bound the live bytes.

[behaviour]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/BEHAVIOUR.md
[cli]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/CLI.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md
[gaps]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/GAPS.md
[limits_and_pacing]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/LIMITS-AND-PACING.md
