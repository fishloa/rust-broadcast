#!/usr/bin/env python3
"""Independent oracle: per-PID max PCR value step in a MPEG-2 TS file.

Deliberately shares no code with `media-doctor` or `mpeg-ts`: it walks the
raw 188-byte packet lattice itself, reads the 6-byte PCR field of every
adaptation field, and reports the largest modular step between consecutive
PCRs on each PID.

Usage: max_pcr_step.py FILE [FILE...]
Prints one line per (file, PID): FILE pid=0xPPPP pcr_n=N max_forward_ms=F max_backward_ms=B discontinuity_indicator_seen=yes/no

TR 101 290 2.3b: private/specs-verified/dvb/dvb-conformance/tr_101_290.md, Table 5.0b.
"""

import sys

PACKET = 188
SYNC = 0x47
PCR_MODULUS = (1 << 33) * 300
CLOCK_27MHZ = 27_000_000


def max_step_ms(path):
    with open(path, "rb") as fh:
        data = fh.read()
    per_pid = {}
    for off in range(0, len(data) - PACKET + 1, PACKET):
        p = data[off:off + PACKET]
        if p[0] != SYNC:
            continue
        pid = ((p[1] & 0x1F) << 8) | p[2]
        afc = (p[3] >> 4) & 0x03
        if not (afc & 0x02):          # no adaptation field => no PCR
            continue
        af_len = p[4]
        if af_len == 0:
            continue
        flags = p[5]
        if not (flags & 0x10):        # PCR_flag
            continue
        base = ((p[6] << 25) | (p[7] << 17) | (p[8] << 9) | (p[9] << 1) | (p[10] >> 7))
        ext = ((p[10] & 0x01) << 8) | p[11]
        pcr = base * 300 + ext
        disc = bool(flags & 0x80)
        per_pid.setdefault(pid, []).append((pcr, disc))

    out = []
    for pid, seq in sorted(per_pid.items()):
        if len(seq) < 2:
            out.append((pid, len(seq), 0, 0, any(d for _, d in seq)))
            continue
        max_forward = 0
        max_backward = 0
        disc_seen = False
        for (a, ad), (b, bd) in zip(seq, seq[1:]):
            disc_seen = disc_seen or ad or bd
            step = (b - a) % PCR_MODULUS
            # TR 101 290 2.3b: the signed difference must lie in 0..100 ms.
            signed = step if step <= PCR_MODULUS // 2 else step - PCR_MODULUS
            if signed > max_forward:
                max_forward = signed
            if signed < 0 and -signed > max_backward:
                max_backward = -signed
        out.append((pid, len(seq), max_forward, max_backward, disc_seen))
    return out


def main(argv):
    for path in argv[1:]:
        try:
            rows = max_step_ms(path)
        except OSError as e:
            print(f"{path}: ERROR {e}")
            continue
        if not rows:
            print(f"{path}: no PCR")
            continue
        for pid, n, forward, backward, disc in rows:
            print(
                f"{path} pid=0x{pid:04X} pcr_n={n} "
                f"max_forward_ms={forward * 1000.0 / CLOCK_27MHZ:.3f} "
                f"max_backward_ms={backward * 1000.0 / CLOCK_27MHZ:.3f} "
                f"discontinuity_indicator_seen={'yes' if disc else 'no'}"
            )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
