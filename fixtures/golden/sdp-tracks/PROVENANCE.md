# sdp-tracks goldens

`transmux.txt` records what `transmux::rtp_sdp::sdp_track` returns for every media section of the same fixtures, the shared reading every RTSP, RTP and WHIP source uses (it replaces the `udp` half of the removed `multimux.txt`); same regeneration switch.

`broadcast-client.txt` records what that crate's SDP media-section interpreter returned over every
`.sdp` fixture in the repo (`test_fixtures::sdp_track_fixtures`) plus the
hand-written cases in `in/` (own work, no third-party content; the sprop-parameter-sets are the
ones already used by `rtsp_pull_golden`). Regenerate with `REGENERATE_SDP_TRACKS_GOLDEN=1`
(refused when `CI` is set); a diff is the interpretation changing and needs a reason. (The
`multimux.txt` row was removed with `multimux::source::sdp::parse_tracks_multimux`, which no
non-test caller used; both sources it described read through `transmux::sdp_track`.)

## Independent oracle

The number of media sections in each fixture is cross-checked against `sdp-types`' own parse of the
same bytes (`accepted_media_indices_match_shared_golden`), so a fixture the interpreter invents a
section for disagrees with the third-party parse. Which sections are playable is this crate's
reading of RFC 2326 §15.1 and has no third-party reader in the repo, so that part pins stability,
not correctness.

`REGENERATE_SDP_TRACKS_GOLDEN` refuses to write when `CI` is set, so a re-record cannot ride along
in a CI run.

## Re-pinned for #4422

Both `transmux.txt` and `broadcast-client.txt` were re-recorded by editing exactly the AAC `esds`
`es_id` from 0 to 1 (`isobmff::mp4esds::AUDIO_ES_ID`, the `ES_ID` every other audio `esds` the
workspace builds already carried; owner decision 2026-12-01 to unify it). No other field of any
row moved: the diff is the four `es_id` values in each file and nothing else.

## Re-pinned for #4630

Both files were re-recorded because `isobmff::AVCConfigurationBox` now carries the bytes after its
record (`trailing`) and its `Debug` text gains `, trailing: []`. The diff is that insertion in each
`AVCConfigurationBox` row and nothing else: with it removed, every old row equals its new row.

## Re-pinned for #5132

H.265 (RFC 7798) became playable. `in/multi-pt-second-usable.sdp` used `H265/90000` as an
unsupported first payload type; its first payload type is now `MPV/90000`, so the fixture still
pins "first listed PT unsupported, second played". Every other row is unchanged;
`broadcast-client.txt` gains the `H265` rows only for that fixture's first PT no longer being
playable.
