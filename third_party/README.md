# third_party

Read-only git submodules of other people's test material. Nothing here is
copied into this repository or the private one: the superproject stores only the
submodule pointer, and the files are used in place. Never commit inside a
submodule.

## mpeg-ff-conformance

- Origin: https://github.com/MPEGGroup/FileFormatConformance (MPEG's ISO base
  media file format conformance suite and the dumps it ships beside each file).
- Pinned commit: `767a5bcb9fa4841d1b3bb0ca112a6e7d4c6bf067`.
- Licence: Clear BSD (code and data). Individual files carry their own contributor
  licences in the suite's `*.json` metadata.
- Media is stored with Git LFS: `git submodule update --init third_party/mpeg-ff-conformance`
  then `git -C third_party/mpeg-ff-conformance lfs pull`.
- Tests reach it through `test_fixtures::conformance()`; with
  `REQUIRE_MPEG_CONFORMANCE=1` (set in CI) its absence is a hard failure,
  otherwise the test skips loudly.
- Excluded from every test, by path: the six Fraunhofer HHI VVC files
  `data/file_features/under_consideration/vvc/RA_BodeMuseum_*.mp4`
  (CC BY-NC-ND 4.0, non-commercial).
