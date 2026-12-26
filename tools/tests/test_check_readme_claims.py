"""Self-test for tools/check-readme-claims.py (#4797)."""

import importlib.util
import pathlib

import pytest

TOOLS = pathlib.Path(__file__).parents[1]
spec = importlib.util.spec_from_file_location("check_readme_claims", TOOLS / "check-readme-claims.py")
claims = importlib.util.module_from_spec(spec)
spec.loader.exec_module(claims)


@pytest.fixture()
def ws(tmp_path):
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs" / "crates-index.toml").write_text(
        '[crate.demo]\nsummary = "demo"\n'
    )
    crate = tmp_path / "demo"
    crate.mkdir()
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "demo"\n[features]\nstd = []\nserver = []\n'
        '[dependencies]\nserde = { version = "1", optional = true }\n'
    )
    (crate / "src").mkdir()
    (crate / "src" / "lib.rs").write_text('#![cfg_attr(not(feature = "std"), no_std)]\n')
    (crate / "README.md").write_text(
        "The `server` feature and serde as an optional dependency.\n"
        "The crate is `no_std` without `std`. The workspace has 1 crate.\n"
    )
    (tmp_path / "README.md").write_text(
        "| [`demo`](demo/) | A demo (feature `server`) | 1 crate |\n"
    )
    (tmp_path / "CLAUDE.md").write_text(
        "- **dash-runtime** over `broadcast-dash`'s MPD model and parser.\n"
    )
    (tmp_path / "docs" / "history").mkdir()
    (tmp_path / "docs" / "history" / "migration-notes-downstream.md").write_text(
        "Status: SHIPPED\n"
    )
    (tmp_path / "docs" / "CRATES.md").write_text("Sans-IO RTMP 1.0 publish and play engine\n")
    (tmp_path / "rtmp-runtime").mkdir()
    (tmp_path / "rtmp-runtime" / "Cargo.toml").write_text('[package]\nname = "rtmp-runtime"\n')
    (tmp_path / "rtmp-runtime" / "README.md").write_text("Both ends.\n")
    return tmp_path


def test_clean_workspace_passes(ws):
    assert claims.check(ws) == []


def test_missing_feature_is_reported(ws):
    readme = ws / "demo" / "README.md"
    readme.write_text(readme.read_text().replace("`server` feature", "feature `missing`"))
    problems = claims.check(ws)
    assert len(problems) == 1, problems
    assert all("has feature `missing`" in p for p in problems)


def test_optional_dependency_is_an_implicit_feature(ws):
    readme = ws / "demo" / "README.md"
    readme.write_text(readme.read_text().replace("`server` feature", "feature `serde`"))
    assert claims.check(ws) == []


def test_nostd_claim_needs_crate_root_attribute(ws):
    (ws / "demo" / "src" / "lib.rs").write_text("#![forbid(unsafe_code)]\n")
    problems = claims.check(ws)
    assert len(problems) == 1, problems
    assert all("no_std claim" in p for p in problems)


def test_stale_statements_fail(ws):
    (ws / "docs" / "CRATES.md").write_text(
        "[`rtmp-runtime`](rtmp-runtime/) | Sans-IO RTMP 1.0 ingest (publish) engine\n"
    )
    (ws / "CLAUDE.md").write_text("- **dash-runtime** bounded MPD parser\n")
    (ws / "docs" / "history" / "migration-notes-downstream.md").write_text("Status: DRAFT\n")
    problems = claims.check(ws)
    assert len(problems) == 3, problems
    assert any("expected `publish and play`" in p for p in problems)
    assert any("expected `broadcast-dash`" in p for p in problems)
    assert any("expected `Status: SHIPPED`" in p for p in problems)


def test_wrong_crate_count_is_reported(ws):
    readme = ws / "README.md"
    readme.write_text(readme.read_text().replace("1 crate |", "12 crates |"))
    assert any("crate count 12" in p for p in claims.check(ws))


_ROW = "| {}, title | {} | The part | both | {} |\n"


def _matrix(ws, *rows, boxes="all 3 ISO/IEC 14496-12:2026 types"):
    (ws / "dvb-si" / "docs").mkdir(parents=True)
    (ws / "dvb-si" / "docs" / "STANDARDS.md").write_text(
        "### Standards supported\n\n"
        f"| {_HEADINGS} |\n|---|---|---|---|\n"
        "| ETSI EN 301 192, t; V1 | u | both | nothing |\n"
        "| ETSI TS 102 727, t; V1 | u | both | nothing |\n"
        "| ETSI TS 102 727, t; V1 | v | both | typed fields |\n"
        "| GY/T 420-2025, GY/T 422-2025, t; 2025 | u | both | nothing; in its scope |\n"
        "<!-- END GENERATED: x -->\n"
    )
    (ws / "isobmff" / "docs").mkdir(parents=True)
    (ws / "isobmff" / "docs" / "COVERAGE.md").write_text(f"Typed 4 of 3 types: {boxes} plus one.\n")
    (ws / "docs" / "STANDARDS.md").write_text("".join(_ROW.format(*row) for row in rows))
    return claims.check_standards_matrix(ws)


_HEADINGS = "Standard and edition | What you can use | Read / write | Still missing"
_AGREEING = (
    ("ETSI EN 301 192", "`dvb-si`", "nothing"),
    ("ETSI TS 102 727", "`dvb-si`", "one descriptor"),
    ("GY/T 420", "`dvb-si`, `transmux`", "the boxes"),
    ("GY/T 422", "`dvb-si`", "nothing"),
    ("ISO/IEC 14496-12:2026", "`isobmff`, `transmux`", "nothing"),
)


def test_an_agreeing_matrix_passes(ws):
    assert _matrix(ws, *_AGREEING) == []


@pytest.mark.parametrize(
    ("index", "row", "expected"),
    [
        (0, ("ETSI EN 301 192", "`dvb-si`", "a table"), "ETSI EN 301 192 misses something"),
        (1, ("ETSI TS 102 727", "`dvb-si`", "nothing"), "ETSI TS 102 727 misses nothing"),
        (3, ("GY/T 422", "`transmux`", "nothing"), "no row with `dvb-si` for GY/T 422"),
        (4, ("ISO/IEC 14496-12:2026", "`isobmff`", "boxes"), "ISO/IEC 14496-12:2026 misses something"),
        (4, ("ISO/IEC 14496-12:2026", "`transmux`", "nothing"), "no row with `isobmff`"),
    ],
)
def test_a_matrix_that_disagrees_is_reported(ws, index, row, expected):
    rows = [*_AGREEING[:index], row, *_AGREEING[index + 1 :]]
    problems = _matrix(ws, *rows)
    assert len(problems) == 1 and expected in problems[0], problems


def test_nothing_missing_needs_every_registered_box(ws):
    problems = _matrix(ws, *_AGREEING, boxes="2 ISO/IEC 14496-12:2026 types")
    assert len(problems) == 1 and "does not say" in problems[0], problems


def _standards_table(ws, *rows, headings=_HEADINGS):
    (ws / "demo" / "README.md").write_text(
        f"| {headings} |\n|---|---|---|---|\n"
        + "".join(f"| S | {row} |\n" for row in rows)
        + "\n| Other | table |\n|---|---|\n| partial | |\n"
    )
    return claims.check(ws)


def test_a_standards_table_in_the_agreed_form_passes(ws):
    assert _standards_table(ws, "The header | read | nothing", "Full-datagram mode | both | partial frames",
        "The trailer | both | none known (not compared with the text)") == []


@pytest.mark.parametrize(
    ("row", "expected"),
    [
        ("The header | read | ", "empty cell"),
        ("Partial | read | nothing", "`Partial` does not say"),
        ("**Full** (scoped) | both | nothing", "`**Full** (scoped)` does not say"),
        ("The header | read | none known", "write `nothing`, or exactly"),
        ("The header | read | as listed", "`as listed` does not say"),
    ],
)
def test_a_row_that_says_nothing_fails(ws, row, expected):
    problems = _standards_table(ws, "The header | read | nothing", row)
    assert len(problems) == 1 and "demo/README.md:4: " in problems[0] and expected in problems[0], problems


def test_other_headings_fail(ws):
    problems = _standards_table(ws, "a | b | c", headings="Standard | Edition | Status | Notes")
    assert len(problems) == 1 and "ends with the columns" in problems[0], problems


@pytest.mark.parametrize("page", ["demo/README.md", "demo/docs/PAGE.md", "docs/PAGE.md"])
@pytest.mark.parametrize("word", ["Partial", "**Full** (packets)", "Partial: the header"])
def test_a_status_column_does_not_come_back(ws, page, word):
    (ws / page).parent.mkdir(exist_ok=True)
    (ws / page).write_text(
        "| Module | Standard | Status |\n|---|---|---|\n| `a` | S 1 | Live |\n"
        f"| `b` | S 2 | {word} |\n"
    )
    problems = claims.check(ws)
    assert len(problems) == 1 and f"{page}:4: `{word}` as a status" in problems[0], problems


def _protocols(ws, overview, details):
    (ws / "docs" / "PROTOCOLS.md").write_text(f"{overview}\n## Details\n\n{details}")
    return claims.check_protocols(ws)


_DETAILS = (
    '| <a id="srt"></a>**SRT** | engine: `A` | engine: `B` | c | s | yes: key | `srt` | no |\n'
    '| <a id="rtp"></a>**RTP** | parts: `A` | syntax | c | s | your TLS | no | part: `x` |\n'
)
_SRT = "| [SRT](#srt) | yes | yes | yes | yes | – |\n"
_RTP = "| [RTP](#rtp) | part | messages only | your TLS | – | part |\n"


def test_an_agreeing_overview_passes(ws):
    assert _protocols(ws, _SRT + _RTP, _DETAILS) == []


@pytest.mark.parametrize(
    ("overview", "expected"),
    [
        (_SRT.replace("| – |", "| yes |") + _RTP, "overview row `srt`"),
        (_SRT + _RTP.replace("part |", "yes |", 1), "overview row `rtp`"),
        (_SRT, "different protocols: rtp"),
        (_RTP + _SRT, "another order"),
        ("", "different protocols: rtp, srt"),
    ],
)
def test_an_overview_that_disagrees_is_reported(ws, overview, expected):
    problems = _protocols(ws, overview, _DETAILS)
    assert len(problems) == 1 and expected in problems[0], problems
