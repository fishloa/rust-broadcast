
### Re-recorded for sixth-edition duration patterns (2026-12)

`dash-validator-findings.txt` changed in one row: `example_G27.mpd` (private ISO example using `Pattern`, `S@p` and an `S` without
`@d`) was `dash-parse-error` and is now `clean`, because `broadcast-dash` reads those elements (ISO/IEC 23009-1:2026 5.3.9.6.5).
