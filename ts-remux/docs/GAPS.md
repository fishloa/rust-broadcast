# ts-remux: what it does not do

[ts-remux README][crate-readme] · [docs.rs](https://docs.rs/ts-remux) · Other pages: [behaviour][behaviour] · [cli][cli] · [limits and pacing][limits_and_pacing] · [verification][verification]

- No **input clock recovery**: an input whose clock differs from the output's fills or drains its queue, and the overflow policy decides.
- No **statistical multiplexing** or rate shaping: payloads are never inspected.
- No **seamless input switching** (a switch is `restart_input`, a time-base discontinuity).
- No **T-STD verification** of the output, and no PCR-only packets to repair an over-long PCR interval: if the output rate is below an input's burst rate,
  the PCR interval grows and `Event::PcrIntervalExceeded` says so.
- No NIT, BAT or EIT-other synthesis; no T2-MI, 204-byte or M2TS output; DVB tables only (no ATSC PSIP).
- `original_network_id` is the caller's or the first input's; a later input with another one is reported, not rewritten in the SDT.

The PCR the library computes is exact to one 27 MHz tick; a stream is within the +-500 ns of ETSI TR 101 290 indicator 2.4 only if
whoever sends it keeps each packet at its slot time. The library produces the values and the due time (`Out::Packets::first_slot`); the pacer owns accuracy on the wire.

[behaviour]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/BEHAVIOUR.md
[cli]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/CLI.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md
[limits_and_pacing]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/LIMITS-AND-PACING.md
[verification]: https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/docs/VERIFICATION.md
