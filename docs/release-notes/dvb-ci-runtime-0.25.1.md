# dvb-ci-runtime 0.25.1

_Released 2026-12-20._

`CiSlotMux` now sends the module only the CA descriptors it can use, and a host can drive the mux through a CA session reopen (#5090, #5091).

## Highlights

- **CAID filtering (fix).** Every `ca_pmt` the mux builds (selection, update, deselect, reselect) is filtered to the module's supported `CA_system_id`s once they are known, keeping the programme- and ES-level `CA_descriptor`s of those systems only. Before, the mux sent them all, so a host moving from `Driver::add_service` to the mux sent the module descriptors for systems it does not support.
- **Module CAIDs.** `CiSlotMux::set_module_caids` / `module_caids` set and read them; `Driver::cam_caids()` exposes the ones learned from `ca_info`.
- **Reselect after a session reopen.** `CiSlotMux::reselect_ca_pmts` returns the `ca_pmt`s for the current selection (first `only`, the rest `add`), with every PID, programme-number and quarantine mapping untouched; `SlotMuxIo::reselect` applies the driver's CAIDs and sends them.
- **Reverse lookup.** `CiSlotMux::service_for_slot_program` resolves a `ca_pmt_reply`, which names only the slot programme number, to its `(source, service)`.
- **Checked send.** `Driver::send_ca_pmt_checked` is public; a `ca_pmt` the stack refuses surfaces as `CaError::NotSent` from the mux call.

## Upgrading

Additive, no source changes needed. If you call `set_module_caids` with a set naming none of a source's `CA_system_id`s, every `CA_descriptor` of that source is dropped (the module is sent a programme with no CA, as `Driver` does under the same filter); this wastes slot bandwidth but is not an error.

## Changes in detail

See the [CHANGELOG](../../dvb-ci-runtime/CHANGELOG.md) for the full list.

---

Published from tag `dvb-ci-runtime-v0.25.1`.
