# PROVENANCE


## Transmux goldens

# Golden outputs

Byte-for-byte expected outputs, generated from the **pre-quick-xml code on `origin/main`
commit `b383d298`** (`refactor!: consolidate duplicated implementations (#1141)`), not from
the quick-xml branch. DASH MPD (default/dynamic/timeline/protected/trick), LL-DASH MPD (plain/rate/utc/timeline), the Smooth manifest of `fixtures/ts/h264-aac.ts`, PlayReady WRMHEADER (with specials), and `Debug` dumps of the MPD/Smooth parse results.

Regenerate (only ever against that main commit, in a separate worktree, never on the
quick-xml branch):

```bash
git worktree add --detach ../qxml-main b383d298
cp transmux/tests/it/golden.rs ../qxml-main/transmux/tests/golden.rs   # the test file is API-identical on main
cd ../qxml-main
GOLDEN_BLESS=<this directory> cargo test -p transmux --test golden --all-features --locked
```

The tests (`transmux/tests/it/golden.rs`) compare the current output to these files and fail on any
byte difference. Intended, documented differences from main are listed in the crate
CHANGELOG `### Changed` section; none of them is exercised by these inputs.

## RTP SDP and HLS IV (W1-T)

`rtp-sdp-h264-aac.sdp`, `rtp-sdp-conn-v4.sdp`, `rtp-sdp-conn-v6.sdp` and `hls-iv.txt` (test: `tests/it/golden_wire.rs`) were
generated from unmodified `main` at commit 182d03f78bd508981c2f2dace5efeebcfe8823d6 with:

    GOLDEN_BLESS=$PWD/fixtures cargo test -p transmux --all-features --locked --test golden_wire

The W1-T `xs:duration` change (Task 12c) intentionally edits the `PT...S` values in the `*.mpd` goldens (listed in the CHANGELOG);
these four files stay byte-identical.


`track-ids.txt`, row `private/fixtures/suites/tsduck/input/test-059.ts` (audit R9-5, #4708; owner-authorised re-pin): tracks 11-16 went from
`11x85 12x48 13x60 14x54 15x8 16x7` to `11x46 12x36 13x36 14x36 15x5 16x4`. That capture's PAT flips between two versions, one listing programme 1045
(PMT PID 400) and one not. The demuxer now treats the dropped programme as gone: its tracks and PIDs are released when the PAT that omits it is
complete, and what the programme's PIDs carry until the PAT lists it again is dropped. Tracks 1-10 and every other row are unchanged.
## CMAF `ftyp` brands (#4704)

`heaac/h264-aac-init-origin-main.bin` had its `ftyp` replaced and nothing else: it was
`iso5`, minor version 512, compatible `iso5` `iso6` `mp41`; it is now `iso6`, minor version
512, compatible `iso6` (`isobmff::writer::FileType::fragmented`, the brand set a fragmented
file this crate writes may state; the old set listed `mp41` and `iso5`, which the
`default-base-is-moof` flag and the version 1 `trun` boxes every fragment may carry exclude).
The `cmaf` hashes of `transmux/tests/it/sweep_output_golden.rs` (`fragment_writer_outputs_are_unchanged`,
`hevc_and_dolby_muxer_outputs_are_unchanged`) were re-pinned for the same reason; with the old
brand set restored in the writer every one of them, and this file, reproduced byte for byte, so
the `ftyp` is the only difference.
The `ftyp` shrank by 8 bytes (28 to 20), so three expectations moved with it and nothing else:
`DAMAGED_FRAGMENT_OFFSET` in `smooth-runtime/tests/it/engine_faults.rs` (8725 to 8717), `INIT_LEN`
in `multimux/src/output/catchup.rs` (652 to 644 plus its 19) and `NON_SPLIT_DIGEST` in
`multimux/tests/it/split_audio.rs`.

## `track-ids.txt`, TS damage policy (#4717)

The three `m6-*.ts` lines changed from `1x8 2x6 3x3 4x2 5x1 6x2` to `1x1 2x1 3x2`. These captures lost
most of their E-AC-3 packets, so every unit of the three E-AC-3 PIDs is damaged; the default
damaged-unit policy (`Drop`) drops a damaged unit whether its packets arrived before or after the
PMT, so those PIDs announce no track, and the Data track on PID 140 loses its one pre-PMT damaged
unit (2 samples to 1). The remaining three Data tracks are unchanged (ids renumbered because the
E-AC-3 tracks no longer precede them). Checked sample by sample against the previous demux output:
every remaining sample is byte- and timestamp-identical to one the old output had.

