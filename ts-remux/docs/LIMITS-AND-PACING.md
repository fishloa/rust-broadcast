# ts-remux: pacing and queue limits

Part of the [ts-remux README](https://github.com/fishloa/rust-broadcast/blob/main/ts-remux/README.md).

`Pacing::Free` (files): the output clock is the slot index. A slot is released only when every input's last PCR lies beyond it, so the output depends on
the data, not on how it was chunked or when you polled. `starving()` names the inputs to read next.
`Pacing::Live`: slot `k` is released when the caller's clock reaches `base + slot(k)`; `next_deadline()` says when.

An input's queue (`max_queued_packets_per_input`) must hold the packets between two of its PCRs plus the lag; `pre_resolve_packets` (not above the queue)
must hold the packets that arrive before the input's PAT and PMTs.

