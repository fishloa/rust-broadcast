# Fixture provenance — `fixtures/si/dsmcc-stream/`

## `stream-descriptors.bin` / `stream-descriptors.xml`

Three `table_id` 0x3D DSM-CC sections built by us, because no capture carries
a non-zero `eventNPT` or any NPT reference descriptor. Authored by this
project, no third-party content; the licence is the repository's.

- `0x8001`: one `stream_event_descriptor` (event id 0x8123, 33-bit `eventNPT` 0x1A5A55A5A with bit 32 set, private data `CAFEBABE`).
- `0x4001`: one `NPT_reference_descriptor` with a distinct value in every field.
- `0x8002`: three descriptors, a variable-length `stream_event_descriptor` first, an NPT reference, then a second `stream_event_descriptor` with a different private-data length.

Tool: TSDuck `tstabcomp` 3.44-4676 (BSD-2-Clause), run 2026-12-24.

```
tstabcomp -o stream-descriptors.bin stream-descriptors.xml
```

| File | SHA-256 |
|---|---|
| `stream-descriptors.xml` | `32887946e31730006c1fc25868e5fe28bb7fce78e6039fe76a1aa74c3bae8911` |
| `stream-descriptors.bin` | `83d78037f2488fcac6304869369f228c69f22b3bed5f82d0c095a8c4901ac617` |

## `stream-descriptors.ts`

The same three sections, one TS packet each on PID 0x0589 (PUSI set, pointer
field 0, continuity counter 0..2, `0xFF` stuffing), written by this project's
script below from `stream-descriptors.bin`. `tstables stream-descriptors.ts
--all-sections --log -p 0x589` reads back the three sections (TIDext 0x8001,
0x4001, 0x8002). SHA-256 `66b4c173dbe38f72672ec2a6109b2a53dc5b92430b5b28f92c07e1ea1e0ee984`.

```python
d = open("stream-descriptors.bin", "rb").read()
out, cc, i = b"", 0, 0
while i < len(d):
    n = 3 + ((d[i + 1] & 0xF) << 8 | d[i + 2]); s = d[i:i + n]; i += n
    pkt = bytes([0x47, 0x40 | (0x0589 >> 8), 0x0589 & 0xFF, 0x10 | cc, 0]) + s
    out += pkt + b"\xff" * (188 - len(pkt)); cc += 1
open("stream-descriptors.ts", "wb").write(out)
```

Layout of what the descriptors rest on:
`private/specs-verified/dvb/dvb-si/dsm-cc-stream-descriptors-evidence.md`.
