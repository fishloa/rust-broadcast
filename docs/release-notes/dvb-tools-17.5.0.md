# dvb-tools 17.5.0

_Released 2027-01-01._

Lockstep minor for `dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance` and `dvb-tools`, from 17.4.0 to 17.5.0. `dvb-tools` dump prints the typed content `dvb-si` 17.5.0 now reads, and the tool ends quietly when its output pipe closes.

## What is new

- `dump` prints the content of a `linkage_descriptor`: the linked service and the typed software update, IP/MAC notification, downloadable font or Native IP data, or that the bytes do not follow their standard.
- `dump` prints the `data_broadcast_id` and the typed selector of `data_broadcast_descriptor` and `data_broadcast_id_descriptor`.
- `dump` prints the MuxCode entries, the M4Mux buffer sizes and the `audioSpecificConfig()` of the MPEG-4 descriptors.
- `dump` prints what the AC-4 descriptor says: channel mode, dialogue enhancement, and for each presentation its channel layout, languages and dialogue enhancement (#5270).

## Fixed

- A closed output pipe (`dvb-tools ... | head`) ends the tool quietly with success instead of panicking in `println!` (#5277).

## Upgrading

No code change is needed. `dvb-tools` is rebuilt against `dvb-si` 17.5.0, `dvb-t2mi` 17.5.0, `dvb-bbframe` 17.5.0, `mpeg-ts` 0.12.3 and `broadcast-common` 15.4.0.

---

Published from tag `v17.5.0`.
