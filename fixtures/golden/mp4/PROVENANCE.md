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

Owner-authorised re-pins for the same policy and the pre-PMT replay path (#4708, #4717), made after
the nightly soak first demuxed these captures at their full length:

- `private/fixtures/suites/tsduck/input/test-002.ts`: tracks 8, 14 and 22 each lose one sample.
  Their PMT ES PIDs 85, 5513 and 5840 carry one or two scrambled packets (TSDuck also reports
  4,072 transport-error packets in the capture); a scrambled packet is dropped before the
  damaged-unit policy can deliver it. The PAT has one version throughout.
- `private/fixtures/suites/tsduck/input/test-062.ts`: 15 tracks become 9. TSDuck counts nine wholly
  scrambled PIDs in each of the two 0x4800 programmes (0x100, 0x110, 0x140, 0x160, 0x161, 0x162,
  0x170, 0x171, 0x172); their units have no clear payload to deliver. The PAT has one version
  throughout, so no programme was dropped.
- `private/fixtures/ts/france-tnt-uhf32-si-audio.ts`: a new track 1 (`1x97`) is AVC 1920x1080 on
  PID 620 (programme 1542), a PMT-declared stream whose intact units were held before the PMT
  under the old mixed replay path. The owner kept it. Every later id shifts by one and the old
  H.264 track 6 drops 108 to 106 units under the same damaged-unit rule.


## `track-ids.txt`, idle subtitle PIDs join late (#5078)

With #5078 a PMT-declared data PID carrying a `subtitling_descriptor`, `teletext_descriptor` or
`VBI_data_descriptor` counts as stepped over from the moment the PMT declares it, so it never holds
`TracksResolved` back; when it first delivers an access unit it joins with a later `TrackAdded`.
Where one of these PIDs is active, its `TrackAdded` now comes after the other data PIDs that
already arrived rather than in PMT order, which renumbers only data tracks (same sample counts,
same codecs; AVC and audio tracks unchanged). Three rows changed:

- `private/fixtures/suites/tsduck/input/test-059.ts`: `6x2 7x46 8x48 9x48 10x48 11x33 12x15` ->
  `6x33 7x15 8x2 9x46 10x48 11x48 12x48` — subtitle PIDs 0x154 (33 samples) and 0x1B8 (15) now join
  after 0x14A/0x14B/0x14C/0x14D (46/48/48/48).
- `private/fixtures/suites/tsduck/input/test-205.ts`: `3x39 4x1003 5x34 6x20 7x19` ->
  `3x1003 4x34 5x20 6x19 7x39` — subtitle PID 0x1F9 (39 samples) now joins last.
- `private/fixtures/suites/tsduck/reference/test-089/test-089.align-000000.ts`: `6x1 7x20` ->
  `6x20 7x1` — subtitle PID 0x154 (20 samples) now joins after PID 0x14A (1).

The private baseline (`private/fixtures/ts/demux-baseline.txt`) gains the same renumbering in its
`live-channels/tf-1-8-mb.ts` section: the two Data tracks swap (`4x2 5x5` -> `4x5 5x2`, PID 0x96
subtitle 5 samples now after 0x97's 2). The public `fixtures/ts/demux-baseline.txt` is unchanged.
