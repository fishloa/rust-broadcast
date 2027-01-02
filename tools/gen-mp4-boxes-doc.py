#!/usr/bin/env python3
"""Generate isobmff/docs/BOXES.md and isobmff/docs/boxes/*.md from the isobmff source.

Sources (all public, nothing hand-typed per box):

* `isobmff/src/coverage/mp4ra.rs`   the typed / held / not-held partition of every MP4RA code
* `isobmff/src/coverage.rs`         `TYPED_BOXES`: four-CC -> Rust type, each with a parse proof
* `isobmff/src/registered.rs`       the typed identifier enums (brand, handler, grouping ...)
* every `pub struct` / `pub enum` in `isobmff/src` (doc comment, public fields, Parse/Serialize impls)

A four-CC that `TYPED_BOXES` does not name is matched to a type by the four-CC the
type's own documentation leads with; when no type does, the page says which module
carries the code, or that the code is an identifier only. Fields are read lexically
(`typed_rustsrc.py`): rustdoc JSON needs a nightly toolchain, which CI does not install.

    python3 tools/gen-mp4-boxes-doc.py           # rewrite the pages
    python3 tools/gen-mp4-boxes-doc.py --check   # exit 1 with a diff if a page is stale
"""

from __future__ import annotations

import argparse
import difflib
import re
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from typed_rustsrc import ROUND_TRIP, words_of, Item, blank_test_modules, fields_cell as _fields_cell, match_close, md_escape, module_doc_lines, module_of, read_items, render_type  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "isobmff" / "src"
DOCS = ROOT / "docs"
DOCS_RS = "https://docs.rs/isobmff/latest/isobmff"
BLOB = "https://github.com/" + "fishloa/rust-broadcast/blob/main/"
SCRIPT = "tools/gen-mp4-boxes-doc.py"

P = argparse.ArgumentParser()
P.add_argument("--check", action="store_true")
P.add_argument("--target-root", type=Path, default=ROOT)
ARGS = P.parse_args()
TARGET = ARGS.target_root


class GenError(Exception):
    pass


# ------------------------------------------------------------------ sources

def parse_mp4ra():
    text = (SRC / "coverage" / "mp4ra.rs").read_text(encoding="utf-8")
    kinds: dict[str, list[str]] = {}
    for m in re.finditer(r"pub const (TYPED_\w+|KNOWN_\w+): &\[TypedRow\] =\s*&\[(.*?)\];", text, re.S):
        kinds[m.group(1)] = re.findall(r'code: "([^"]*)"', m.group(2))
    enum_map = {}
    em = re.search(r"pub fn rows\(self\).*?match self \{(.*?)\n        \}", text, re.S)
    for m in re.finditer(r"Self::(\w+) => (\w+),", em.group(1)):
        enum_map[m.group(1)] = m.group(2)
    not_registered = {}
    nr = re.search(r"pub const TYPED_NOT_REGISTERED.*?= &\[(.*?)\n\];", text, re.S)
    for m in re.finditer(r"kind: TypedKind::(\w+),\s*code: \"([^\"]*)\",\s*reason: \"((?:[^\"\\]|\\.)*)\"", nr.group(1)):
        not_registered[(m.group(1), m.group(2))] = m.group(3)
    spec_only = set(re.findall(r'"([^"]+)"', re.search(r"pub const SPEC_ONLY.*?= &\[(.*?)\];", text, re.S).group(1)))
    tables = []
    tstart = text.index("pub const TABLES")
    body = text[tstart:]
    for m in re.finditer(r"Table \{\s*csv: \"([^\"]+)\",\s*rows: (\d+),\s*typed: &\[([^\]]*)\],", body):
        end = match_close(body, body.index("{", m.start()), "{", "}")
        blk = body[m.start() : end]

        def arr(label):
            i = blk.index(label + ": &[") + len(label) + 3
            j = match_close(blk, i, "[", "]")
            return blk[i + 1 : j]

        held = re.findall(r'"([^"]*)"', arr("untyped_held"))
        unheld = re.findall(r'"([^"]*)"', arr("untyped_unheld"))
        na = re.findall(r'code: "([^"]*)",\s*reason: "((?:[^"\\]|\\.)*)"', arr("not_applicable"))
        tables.append(
            dict(csv=m.group(1), rows=int(m.group(2)), typed=re.findall(r"TypedKind::(\w+)", m.group(3)), held=held, unheld=unheld, na=na)
        )
    return kinds, enum_map, not_registered, spec_only, tables


def parse_typed_boxes():
    text = (SRC / "coverage.rs").read_text(encoding="utf-8")
    out = {}
    for m in re.finditer(r'p_\w+: b"([ -~]{4})", crate::(\w+)::(\w+),', text):
        out[m.group(1).rstrip()] = (m.group(2), m.group(3))
    for m in re.finditer(r'p_\w+: b"([ -~]{4})", "[^"]*", "(\w+)";', text):
        out.setdefault(m.group(1).rstrip(), (None, m.group(2)))
    return out


def parse_registered():
    text = (SRC / "registered.rs").read_text(encoding="utf-8")
    out = {}
    for m in re.finditer(r"registered_code_enum! \{(.*?)\n\}", text, re.S):
        body = m.group(1)
        head = re.search(r"((?:\s*///[^\n]*\n)+)\s*(\w+) \{", body)
        doc = " ".join(l.strip()[3:].strip() for l in head.group(1).strip().splitlines())
        name = head.group(2)
        rows = re.findall(r'\w+ => b"([^"]*)", "[^"]*", "((?:[^"\\]|\\.)*)";', body)
        out[name] = (doc, rows)
    return out


# ------------------------------------------------------------------ resolution

ITEMS = read_items(SRC)
BY_NAME: dict[str, list[Item]] = defaultdict(list)
for it in ITEMS:
    BY_NAME[it.name].append(it)

FIRST_CODE: dict[str, list[Item]] = defaultdict(list)
for it in ITEMS:
    if it.name.endswith("Error"):
        continue
    seen = set()
    for pos, m in enumerate(re.finditer(r"[`'\"]([^`'\"()]{4})(?=[`'\"])", it.doc[:200])):
        c = m.group(1).rstrip()
        if c in seen:
            continue
        seen.add(c)
        FIRST_CODE[c].append((pos, it))

LITERAL_HOME: dict[str, set[str]] = defaultdict(set)
SKIP_LIT = {"coverage", "registered", "box_types", "codes", "registry"}
for f in sorted(SRC.rglob("*.rs")):
    rel = f.relative_to(SRC)
    if rel.parts[0] in SKIP_LIT or "tests" in rel.parts or f.stem in SKIP_LIT:
        continue
    t = f.read_text(encoding="utf-8")
    top = rel.parts[0].removesuffix(".rs")
    for m in re.finditer(r'b"([ -~]{4})"', t):
        LITERAL_HOME[m.group(1).rstrip()].add(top)


CODE_HOMES: dict[str, list[tuple[str, str, str | None]]] = defaultdict(list)
NOT_HOME_TYPES = {"Self", "Box", "Some", "Ok", "Err", "Option", "Vec", "Reader", "Error", "Result", "SampleEntryVariant", "String", "Cow", "Writer"}
LIT = r'b"[ -~]{4,5}"'
CONST_REF = r"(?:\w+::)*[A-Z][A-Z0-9_]+"
ARM = re.compile(r"((?:(?:" + LIT + "|" + CONST_REF + r")\s*\|\s*)*(?:" + LIT + "|" + CONST_REF + r"))\s*(?:if .*?)?=>")
MACRO_HOME = re.compile(r'\b([A-Z][A-Za-z0-9]*),\s*(?:[A-Z][A-Z0-9_]*,\s*)?\*?b?"([ -~]{4})"')
MACRO_CONST = re.compile(r"\b([A-Z][A-Za-z0-9]*),\s*([A-Z][A-Z0-9_]+),")
CONST_DEF = re.compile(r"const (\w+): [^=]+?=\s*[^;]*?b\"([ -~]{4})\"")
DOC_TABLE = re.compile(r"\[`(\w+)`\]\s*\|\s*`([ -~]{4})`")
IMPL_HEAD = re.compile(r"^impl(?:<[^>{]*>)?\s+(?:[\w:]+(?:<[^>{]*>)?\s+for\s+)?(\w+)", re.M)
CONSTMAP: dict[str, str] = {}


def source_files():
    for f in sorted(SRC.rglob("*.rs")):
        rel = f.relative_to(SRC)
        if rel.parts[0] in SKIP_LIT or "tests" in rel.parts or f.stem in SKIP_LIT or f.stem in ("tests",) or f.stem.endswith("_tests"):
            continue
        yield f, blank_test_modules(f.read_text(encoding="utf-8")), module_of(f, SRC)


def synth(nm, f, mod, names):
    if nm in names:
        return True
    if not re.search(r"(?:Box|Entry|Record|Property|Atom|Group)$", nm):
        return False
    it = Item(nm, "struct", "", f, mod, private_fields=True, read=True, write=True)
    ITEMS.append(it)
    BY_NAME[nm].append(it)
    names.add(nm)
    return True


def scan_code_homes() -> None:
    names = {i.name for i in ITEMS}
    files = list(source_files())
    for f, text, mod in files:
        for m in CONST_DEF.finditer(text):
            CONSTMAP[m.group(1)] = m.group(2).rstrip()
    for f, text, mod in files:
        heads = [(m.start(), m.group(1)) for m in IMPL_HEAD.finditer(text)]
        for m in ARM.finditer(text):
            codes = []
            for el in re.split(r"\s*\|\s*", m.group(1)):
                if el.startswith('b"'):
                    codes.append(el[2:-1].rstrip())
                else:
                    c = CONSTMAP.get(el.split("::")[-1])
                    if c:
                        codes.append(c)
            if not codes:
                continue
            expr = text[m.end() : m.end() + 500]
            cut = re.search(r'\n\s*(?:\|?\s*(?:b"[ -~]{4,5}"|' + CONST_REF + r")\s*(?:\||=>|if )|_\s*=>|\}\s*\n)", expr)
            expr = expr[: cut.start()] if cut else expr
            hit = None
            sm = re.match(r"\s*Self::(\w+)", expr)
            if sm:
                enc = [n for pos, n in heads if pos < m.start()]
                if enc and enc[-1] in names:
                    hit = ("variant", enc[-1], sm.group(1))
            if hit is None:
                vm = re.match(r"\s*(?:(?:Some|Ok)\()?\s*(?:\w+::)*([A-Z]\w+)::([A-Z]\w*)\b", expr)
                if vm and vm.group(1) in names and vm.group(1) not in NOT_HOME_TYPES and not re.match(r"(Parse|From|New)", vm.group(2)) and vm.group(2)[:1].isupper() and not vm.group(2).isupper():
                    hit = ("variant", vm.group(1), vm.group(2))
            if hit is None:
                tm = re.search(r"(?:<)?(?:\w+::)*([A-Z]\w+)(?: as [\w:<>]+>)?::(?:bare_parse|parse\w*|from_\w+|try_from\w*)\(", expr)
                if tm and tm.group(1) in names and tm.group(1) not in NOT_HOME_TYPES:
                    hit = ("type", tm.group(1), None)
            if hit:
                for c in codes:
                    CODE_HOMES[c].append(hit + (mod,))
        for m in MACRO_HOME.finditer(text):
            if m.group(1) not in NOT_HOME_TYPES and synth(m.group(1), f, mod, names):
                CODE_HOMES[m.group(2).rstrip()].append(("type", m.group(1), None, mod))
        for m in MACRO_CONST.finditer(text):
            c = CONSTMAP.get(m.group(2))
            if c and m.group(1) not in NOT_HOME_TYPES and synth(m.group(1), f, mod, names):
                CODE_HOMES[c].append(("type", m.group(1), None, mod))
    for f in sorted(SRC.rglob("*.rs")):
        if "tests" in f.relative_to(SRC).parts:
            continue
        for m in DOC_TABLE.finditer("\n".join(l.strip()[3:] for l in f.read_text(encoding="utf-8").splitlines() if l.strip().startswith("//!"))):
            if synth(m.group(1), f, module_of(f, SRC), names):
                CODE_HOMES[m.group(2).rstrip()].append(("type", m.group(1), None, module_of(f, SRC)))
    for f, text, mod in files:
        for m in re.finditer(r"fn is_(\w+?)(?:_key)?\([^)]*\)[^{]*\{(.*?)\n\}", text, re.S):
            cands = sorted((i for i in ITEMS if i.module.split("::")[0] == mod.split("::")[0] and m.group(1).title().replace("_", "") in i.name), key=lambda i: len(i.name))
            if cands:
                for c in re.findall(r'b"([a-z]{4})"', m.group(2)):
                    CODE_HOMES[c].append(("type", cands[0].name, None, mod))
    for f, text, mod in files:
        for im in re.finditer(r"impl(?:<[^>{]*>)?\s+(?:[\w:]+::)?Parse(?:With)?(?:<[^>{]*>)?\s+for\s+(\w+)[^{]*\{", text):
            body = text[im.end() : match_close(text, im.end() - 1, "{", "}")]
            for cm in re.finditer(r"&(?:\w+::)*([A-Z][A-Z0-9_]+)\b", body):
                c = CONSTMAP.get(cm.group(1))
                if c and im.group(1) in names:
                    CODE_HOMES[c].append(("type", im.group(1), None, mod))
    lower = {n.lower(): n for n in names}
    for f, text, mod in files:
        for m in re.finditer(r"((?:///[^\n]*\n)+)\s*(?:pub(?:\([^)]*\))? )?const \w+: [^=;]+=\s*[^;]*?b\"([ -~]{4})\"", text):
            for w in re.findall(r"[A-Z]\w{4,}", m.group(1)):
                if w.lower() in lower:
                    CODE_HOMES[m.group(2).rstrip()].append(("type", lower[w.lower()], None, mod))
                    break


scan_code_homes()

MOD_VISIBLE: dict[str, str] = {}


def top_mod(it: Item) -> str:
    return it.module.split("::")[0]


def page_of(it: Item) -> str:
    if it.module == "init_segment::sample_tables":
        return "sample-tables"
    return BOX_PAGE_BY_MODULE.get(top_mod(it), "other-boxes")


def reexported(it: Item) -> bool:
    if "::" not in it.module:
        return True
    top, sub = it.module.split("::", 1)
    sub = sub.split("::")[0]
    mp = SRC / top / "mod.rs"
    if not mp.exists():
        mp = SRC / f"{top}.rs"
    if not mp.exists():
        return False
    key = mp.as_posix()
    if key not in MOD_VISIBLE:
        MOD_VISIBLE[key] = mp.read_text(encoding="utf-8")
    t = MOD_VISIBLE[key]
    if re.search(r"pub use (?:self::)?" + re.escape(sub) + r"::\*", t):
        return True
    return any(re.search(r"\b" + re.escape(it.name) + r"\b", m.group(0)) for m in re.finditer(r"pub use [^;]*;", t, re.S))


def path_is_public(it: Item) -> bool:
    parts = it.module.split("::")
    for n, seg in enumerate(parts):
        parent = SRC / "lib.rs" if n == 0 else (SRC.joinpath(*parts[:n]) / "mod.rs")
        if n and not parent.exists():
            parent = SRC.joinpath(*parts[:n - 1]) / f"{parts[n - 1]}.rs"
        if not parent.exists() or not re.search(r"^\s*pub mod " + re.escape(seg) + r"\b", parent.read_text(encoding="utf-8"), re.M):
            return False
    return True


def link(it: Item) -> str:
    kind = "struct" if it.kind == "struct" else "enum"
    top = top_mod(it)
    if path_is_public(it):
        return f"[`{it.name}`]({DOCS_RS}/{'/'.join(it.module.split('::'))}/{kind}.{it.name}.html)"
    if reexported(it):
        return f"[`{it.name}`]({DOCS_RS}/{top}/{kind}.{it.name}.html)"
    return f"[`{it.name}`]({DOCS_RS}/?search={it.name})"


def pick(name: str, module: str | None) -> Item | None:
    c = BY_NAME.get(name, [])
    if module:
        cm = [i for i in c if i.module.split("::")[0] == module]
        if cm:
            c = cm
    return c[0] if c else None


SUFFIX_PREF = {
    "SampleEntry": ("Entry", "SampleEntry"),
    "SampleEntryBox": ("Box", "Record", "Config"),
}


def resolve(kind: str, code: str, typed_boxes) -> tuple[list[Item], str]:
    if kind in ("Box", "ItemProperty", "SampleEntryBox") and code in typed_boxes:
        mod, name = typed_boxes[code]
        it = pick(name, mod)
        if it:
            return [it], "type"
    allc = FIRST_CODE.get(code, [])
    if kind != "SampleGroup":
        allc = [(p_, i) for p_, i in allc if not i.module.startswith("sample_groups")]
    good = [(p_, i) for p_, i in allc if not re.search(r"Reserved|Raw|Iter|Builder|Child|Fields|Parts|Kind$|Flags|Wave|Config$", i.name)] or allc
    good = sorted(good, key=lambda pi: (pi[0] > 0, not pi[1].name.endswith(("Box", "Entry", "Record", "Property")), len(pi[1].name)))
    cands = [i for _, i in good]
    if good and good[0][0] == 0:
        cands = [i for p_, i in good if p_ == 0]
    pref = SUFFIX_PREF.get(kind)
    if pref:
        pc = [i for i in cands if i.name.endswith(pref)]
        cands = pc or cands
    if kind == "SampleEntry":
        pc = [i for i in cands if "Entry" in i.name]
        cands = pc or cands
    if cands:
        return cands[:3], "type"
    if code in typed_boxes:
        mod, name = typed_boxes[code]
        it = pick(name, mod)
        if it:
            return [it], "type"
    homes = [h for h in CODE_HOMES.get(code, []) if h[0] == "type"]
    if kind != "SampleGroup":
        homes = [h for h in homes if not h[3].startswith("sample_groups")]
    if kind == "SampleEntry":
        homes = [h for h in homes if "sample_entries" in h[3] or "init_segment" in h[3]] or homes
    for _, tname, _, hmod in homes:
        it = pick(tname, hmod.split("::")[0])
        if it:
            return [it], "type"
    for _, ename, var, hmod in [h for h in CODE_HOMES.get(code, []) if h[0] == "variant"]:
        it = pick(ename, hmod.split("::")[0])
        if it:
            return [it], f"variant:{var}"
    mods = sorted(LITERAL_HOME.get(code, ()))
    if len(mods) >= 1:
        for md in mods:
            sole = [i for i in ITEMS if top_mod(i) == md and i.kind == "struct" and i.read and i.write and not i.name.endswith(("Error", "Iter", "Builder")) and "::" not in i.module]
            if len(sole) == 1 and re.search(r"(?:Box|Record|Entry)$", sole[0].name):
                return [sole[0]], "type"
    if mods:
        return [], "module:" + ",".join(f"`{m}`" for m in mods[:3])
    return [], "identifier"


# ------------------------------------------------------------------ item facts

BARE_CLAUSE = re.compile(r"§\s?[0-9A-Z][0-9A-Za-z.]*[0-9a-z]")
CLAUSE = re.compile(r"\(([^()]*§[^()]*)\)")
STD = re.compile(r"((?:ISO/IEC|ISO|ITU-T|ETSI|3GPP|SMPTE|DASH-IF|AOMedia|AV1|Apple|QuickTime|Dolby|DTS|Microsoft|Adobe|OMA|GoPro|W3C|IETF|RFC)[^()§;,]{0,60}?\d{2,}[^()§;,]{0,25}|Apple[^()§;]{0,50}|QuickTime[^()§;]{0,40})")


STD_RANK = [(re.compile(r"^(?:ISO|ITU-T|ETSI|3GPP|SMPTE|AOMedia|W3C|IETF|RFC|ANSI)"), 0),
            (re.compile(r"^(?:AV1|Dolby|DTS|OMA|Microsoft|Adobe|Apple|QuickTime)"), 1)]
STD_CLAUSE = re.compile(r"((?:ISO/IEC|ISO|ITU-T|ETSI|3GPP|SMPTE|DASH-IF|AOMedia|AV1|Apple|QuickTime|Dolby|DTS|Microsoft|Adobe|OMA|GoPro|W3C|IETF|RFC)[^§;()`|]{0,70}?)\s*§\s?([0-9A-Z][0-9A-Za-z.]*[0-9a-z]?)")


def std_rank(name: str) -> int:
    for rx, r in STD_RANK:
        if rx.match(name):
            return r
    return 2


def standards_of(it: Item) -> str:
    texts = [it.doc] + [f.doc for f in it.fields]
    md = module_doc_lines(it.file)
    found: list[tuple[int, int, str]] = []
    for pos, t in enumerate(texts + [md]):
        for m in STD_CLAUSE.finditer(t):
            name = re.sub(r"\s+", " ", m.group(1)).strip(" ,.:")
            if re.search(r"\d{2,}", name) or name.startswith(("DASH-IF", "GoPro", "Apple", "QuickTime")):
                found.append((std_rank(name), pos, f"{name} §{m.group(2)}"))
    if not found:
        return standard_of_legacy(it)
    found.sort(key=lambda x: (x[0], x[1]))
    seen: list[str] = []
    for _, _, f in found:
        if f not in seen:
            seen.append(f)
    out = seen[0]
    if len(seen) > 1:
        out += "<br>also " + "; ".join(seen[1:3])
    return out


ACRONYMS = {"Avc": "AVC", "Hevc": "HEVC", "Vvc": "VVC", "Evc": "EVC", "Mpeg": "MPEG", "Av1": "AV1", "Vp9": "VP9", "Vp8": "VP8", "Ac3": "AC-3", "Ac4": "AC-4",
            "Ec3": "E-AC-3", "Dts": "DTS", "Aac": "AAC", "Cenc": "CENC", "Hdr": "HDR", "Jpeg": "JPEG", "Mp4": "MP4", "Mp4a": "MP4 audio", "Mp4v": "MP4 visual",
            "Mp4s": "MP4 systems", "Sdp": "SDP", "Rtp": "RTP", "Srtp": "SRTP", "Pat": "PAT", "Pmt": "PMT", "Ts": "TS", "Od": "OD", "Id": "ID", "Uri": "URI",
            "Xml": "XML", "Url": "URL", "Uuid": "UUID", "Dash": "DASH", "Emsg": "Event Message", "Mpeg2": "MPEG-2", "Mpeg4": "MPEG-4", "Av3a": "AV3A", "J2k": "JPEG 2000", "J2k1": "JPEG 2000 (j2k1)", "Id3v2": "ID3v2", "V3c": "V3C", "Mp4a": "MP4 audio", "Mp4v": "MP4 visual", "Mp4s": "MP4 systems", "Avs2": "AVS2", "Tuwa": "T/UWA", "Lavs": "LAVS", "3d": "3D", "Mpegh3d": "MPEG-H 3D", "Threegpp": "3GPP", "Threegpp2": "3GPP2", "Fd": "FD", "Af": "AF", "Stereoscopic3d": "Stereoscopic 3D", "Ts": "TS", "Cvo": "CVO", "Pcm": "PCM", "Dvb": "DVB", "Drc": "DRC", "Atsc": "ATSC", "Hls": "HLS",
            "Camm": "CAMM", "Gpmf": "GPMF", "Avs": "AVS", "Avs3": "AVS3", "Iamf": "IAMF", "Opus": "Opus", "Flac": "FLAC", "Alac": "ALAC", "Cmaf": "CMAF",
            "Heif": "HEIF", "Avif": "AVIF", "Exif": "Exif", "Xmp": "XMP", "Oma": "OMA", "Drm": "DRM", "Mvc": "MVC", "Svc": "SVC", "Nalu": "NAL unit", "Mhas": "MHAS",
            "Iso": "ISO", "Qt": "QuickTime", "Cuvv": "CUVV", "Dovi": "Dolby Vision", "Hrd": "HRD", "Sei": "SEI", "Mdcv": "MDCV", "Clli": "CLLI", "Ipma": "IPMA",
            "Iloc": "ILOC", "Iinf": "IINF", "Pssh": "PSSH", "Tenc": "TENC", "Senc": "SENC", "Saio": "SAIO", "Saiz": "SAIZ", "Sidx": "SIDX", "Ssix": "SSIX"}


def humanize(rust: str, title: bool = True) -> str:
    out = []
    for w in words_of(rust):
        w = ACRONYMS.get(w.capitalize() if w.islower() else w, w)
        out.append(w if (title or w.isupper()) else w.lower())
    return " ".join(out)


NAME_END = re.compile(r"(?:Box|Entry|Atom|Record|Property|Group|Configuration|Header)$")


CENC_DOCS = "https://docs.rs/isobmff/latest/isobmff/cenc"
PROTECTED_ENTRY_NOTE = {
    "encv": "protected visual entry: read as [`SampleEntryVariant::Unknown`](https://docs.rs/isobmff/latest/isobmff/init_segment/enum.SampleEntryVariant.html) (an `OpaqueBox`); its `sinf` child is typed through "
            f"[`sinf_of_sample_entry`]({CENC_DOCS}/fn.sinf_of_sample_entry.html) and the cleartext entry it wraps through [`clear_sample_entry`]({CENC_DOCS}/fn.clear_sample_entry.html)",
}


def box_name(it: Item) -> str:
    d = re.split(r" \(|\s—\s|\. |: |, ", it.doc)[0].strip()
    d = re.sub(r"^(?:A|An|The)\s+(?:parsed/owned\s+)?", "", d)
    if d and "`" not in d and len(d.split()) <= 8 and NAME_END.search(d) and not re.search(r"\b(?:of|for|that|which|with)\b", d):
        return d[:1].upper() + d[1:]
    return humanize(it.name)


def standard_of_legacy(it: Item) -> str:

    texts = [it.doc] + [f.doc for f in it.fields] + [module_doc_lines(it.file)]
    mod_std = ""
    md = module_doc_lines(it.file)
    m = STD.search(md)
    if m:
        mod_std = m.group(1).strip(" .,")
    for t in texts:
        m = CLAUSE.search(t)
        if m:
            s = re.sub(r"`[^`]*`,?\s*", "", m.group(1)).strip(" .,")
            if s.startswith("§"):
                s = f"{mod_std} {s}".strip()
            return s.replace("|", "/")
    for t in texts:
        m = BARE_CLAUSE.search(t)
        if m:
            return f"{mod_std} {m.group(0)}".strip()
    for t in texts:
        m = STD.search(t)
        if m:
            return m.group(1).strip(" .,") + " (no clause cited)"
    return mod_std + " (no clause cited)" if mod_std else "not cited"


def item_url(it: Item) -> str:
    return re.search(r"\]\((.*)\)$", link(it)).group(1)


def url_of(name: str) -> str | None:
    c = BY_NAME.get(name)
    if not c or c[0].module.startswith("coverage"):
        return None
    u = item_url(c[0])
    return None if "?search=" in u else u


def fields_cell(it: Item) -> str:
    return _fields_cell(it, url_of)


def typing_note(it: Item) -> str:
    body_fields = [f for f in it.fields if f.name not in ("version", "flags") and not ROUND_TRIP.match(f.name)]
    if body_fields and all(f.opaque for f in body_fields):
        return "payload kept as bytes"
    ob = [f.name for f in it.fields if f.opaque and not ROUND_TRIP.match(f.name)]
    if ob:
        return "bytes kept: " + ", ".join(f"`{n}`" for n in ob)
    return ""


def rw(it: Item) -> str:
    return " + ".join(x for x, on in (("read", it.read), ("write", it.write)) if on) or "via parent"


# ------------------------------------------------------------------ grouping

BOX_PAGE_BY_MODULE = {
    "init_segment": "movie-and-tracks", "track_reference": "movie-and-tracks", "track_desc": "movie-and-tracks",
    "segments": "movie-and-tracks", "edit_timeline": "movie-and-tracks", "multiview": "movie-and-tracks",
    "operating_points": "movie-and-tracks", "index_boxes": "movie-and-tracks", "box_types": "movie-and-tracks",
    "box_support": "movie-and-tracks", "audio_boxes": "movie-and-tracks", "audio_elements": "movie-and-tracks",
    "visual_ext": "movie-and-tracks", "hdr_boxes": "movie-and-tracks", "dims": "movie-and-tracks",
    "timing": "sample-tables", "sample_tables_extra": "sample-tables", "sample_table": "sample-tables",
    "sample_groups": "sample-tables", "movie_fragment": "fragments", "emsg": "fragments", "frag_layout": "fragments",
    "frag_offsets": "fragments", "cenc": "encryption", "scheme": "encryption", "seig": "encryption",
    "oma_drm": "encryption", "isma": "encryption", "adobe": "encryption", "dece": "encryption",
    "metadata": "metadata", "gpmf": "metadata", "camm": "metadata", "threegpp": "metadata", "jp2": "still-images",
    "j2k": "still-images", "jxl": "still-images", "item": "still-images", "image": "still-images",
    "image_props": "still-images", "image_derived": "still-images", "image_groups": "still-images",
    "image_brands": "still-images", "image_sequence": "still-images", "region": "still-images",
    "integrity": "still-images", "meta_track": "metadata-tracks", "event_track": "metadata-tracks",
    "atsc_event": "metadata-tracks", "onvif_export": "metadata-tracks", "quicktime": "quicktime",
    "hint": "hint-and-delivery", "file_delivery": "hint-and-delivery", "smooth": "hint-and-delivery",
    "piff": "hint-and-delivery", "dvb_file": "hint-and-delivery", "watermark": "hint-and-delivery",
    "cmaf_ari": "hint-and-delivery", "cmaf_brands": "hint-and-delivery",
}

PAGES = [
    ("movie-and-tracks", "Movie, tracks and media information", "Boxes that describe the movie, its tracks, their timing and the media information tree."),
    ("sample-tables", "Sample tables and sample groups", "Boxes that locate, time and group samples; the group entries are on the sample-groups page."),
    ("fragments", "Movie fragments and event messages", "Boxes of fragmented files, segment indexes and in-band events."),
    ("encryption", "Protection and encryption", "Common encryption, protection scheme and DRM-system boxes."),
    ("metadata", "Metadata and user data", "`udta`, `meta`, iTunes-style atoms, GoPro and camera metadata."),
    ("metadata-tracks", "Metadata tracks and timed events", "Boxes of metadata and event tracks."),
    ("still-images", "Still images and items", "HEIF, AVIF, JPEG 2000 and JPEG XL: item boxes, item properties, item types, references and entity groups."),
    ("quicktime", "QuickTime", "Atoms a `.mov` carries."),
    ("hint-and-delivery", "Hint tracks, file delivery and streaming formats", "RTP/MPEG-2 hint tracks, FLUTE file delivery, Smooth, PIFF and DVB file formats."),
    ("other-boxes", "Other boxes", "Boxes in modules that are not grouped above, listed with the module that holds them."),
    ("sample-entries", "Sample entries", "The `stsd` entries: one per codec or timed-data format."),
    ("codec-config", "Codec configuration records and sample-entry children", "Boxes that live inside a sample entry: codec configuration, colour, aspect, bit rate, spatial, 3D."),
    ("sample-groups", "Sample groups", "`grouping_type` values of `sbgp`/`sgpd`."),
    ("identifiers", "Identifiers typed as enums", "Brands, handler types, track references, track groups, track selection attributes, key namespaces, schemes, auxiliary information types, colour types and data references."),
    ("not-typed", "What is held but not typed", "MP4RA codes the crate does not type, and why."),
]
PAGE_TITLE = {p[0]: p[1] for p in PAGES}
PAGE_BLURB = {p[0]: p[2] for p in PAGES}

KIND_PAGE = {
    "SampleEntry": "sample-entries", "SampleEntryBox": "codec-config", "SampleGroup": "sample-groups",
    "ItemProperty": "still-images", "ItemType": "still-images", "Reference": "still-images",
    "EntityGroup": "still-images", "UdtaAtom": "metadata", "QtAtom": "quicktime",
}
IDENT_KINDS = ["Brand", "Handler", "TrackReference", "TrackGroup", "TrackSelection", "KeyNamespace", "Scheme", "AuxInfoType", "ColourType", "DataReference"]
KIND_LABEL = {
    "Box": "box", "QtAtom": "QuickTime atom", "UdtaAtom": "user-data atom", "SampleEntry": "sample entry",
    "SampleEntryBox": "sample-entry child", "ItemProperty": "item property", "ItemType": "item type",
    "Reference": "item reference", "EntityGroup": "entity group", "SampleGroup": "sample group",
    "TrackGroup": "track group", "TrackReference": "track reference", "TrackSelection": "track selection attribute",
    "KeyNamespace": "key namespace", "Scheme": "scheme", "AuxInfoType": "auxiliary information type",
    "ColourType": "colour type", "DataReference": "data reference", "Brand": "brand", "Handler": "handler type",
}
IDENT_ENUM = {
    "Brand": "Brand", "Handler": "HandlerType", "TrackReference": "TrackReferenceType", "TrackGroup": "TrackGroupType",
    "TrackSelection": "TrackSelectionType", "KeyNamespace": "KeyNamespace", "Scheme": "RestrictedSchemeType",
    "SampleGroup": "SampleGroupType",
}
KIND_ORDER = ["Box", "QtAtom", "UdtaAtom", "SampleEntry", "SampleEntryBox", "ItemProperty", "ItemType", "Reference", "EntityGroup", "SampleGroup"] + IDENT_KINDS
KIND_TABLE_NAME = {
    "TYPED_BOXES_MP4RA": "Box", "TYPED_QT_ATOMS": "QtAtom", "TYPED_UDTA_ATOMS": "UdtaAtom", "TYPED_SAMPLE_ENTRIES": "SampleEntry",
    "TYPED_SAMPLE_ENTRY_BOXES": "SampleEntryBox", "TYPED_ITEM_PROPERTIES": "ItemProperty", "TYPED_ITEM_TYPES": "ItemType",
    "TYPED_REFERENCES": "Reference", "TYPED_ENTITY_GROUPS": "EntityGroup", "TYPED_SAMPLE_GROUPS": "SampleGroup",
    "TYPED_TRACK_GROUPS": "TrackGroup", "TYPED_TRACK_REFERENCES": "TrackReference", "TYPED_TRACK_SELECTION": "TrackSelection",
    "TYPED_KEY_NAMESPACES": "KeyNamespace", "TYPED_SCHEMES": "Scheme", "TYPED_AUX_INFO_TYPES": "AuxInfoType",
    "TYPED_COLOUR_TYPES": "ColourType", "TYPED_DATA_REFERENCES": "DataReference", "KNOWN_BRANDS": "Brand", "KNOWN_HANDLERS": "Handler",
}


def plural(kind):
    l = KIND_LABEL[kind]
    return {"box": "boxes", "sample entry": "sample entries", "sample-entry child": "sample-entry children", "item property": "item properties", "entity group": "entity groups", "brand": "brands"}.get(l, l + "s")


def cell_code(code: str) -> str:
    return "`" + code.replace("|", "\\|") + "`" if code.strip() else "` `"


# ------------------------------------------------------------------ build

def build():
    kinds, enum_map, not_registered, spec_only, tables = parse_mp4ra()
    typed_boxes = parse_typed_boxes()
    registered = parse_registered()
    by_kind: dict[str, list[str]] = {}
    for tname, codes in kinds.items():
        by_kind[KIND_TABLE_NAME[tname]] = codes
    pages: dict[str, list[str]] = defaultdict(list)
    counts = defaultdict(lambda: [0, 0, 0, 0])  # rows, typed-struct, module-only, identifier
    box_groups: dict[str, list] = defaultdict(list)
    reg_rows: dict[str, dict] = {}
    for enum, (_, rows) in registered.items():
        reg_rows[enum] = {c.rstrip(): d for c, d in rows}

    not_typed_codes: list[tuple[str, str, str]] = []
    rows_by_page: dict[str, list[tuple]] = defaultdict(list)
    for kind in KIND_ORDER:
        codes = by_kind.get(kind, [])
        for code in codes:
            counts[kind][0] += 1
            if kind in IDENT_KINDS:
                enum = IDENT_ENUM.get(kind)
                desc = reg_rows.get(enum, {}).get(code, "") if enum else ""
                rows_by_page["identifiers"].append((kind, code, None, "identifier", desc))
                counts[kind][2] += 1
                continue
            its, how = resolve(kind, code, typed_boxes)
            if how == "type":
                counts[kind][1] += 1
            elif how.startswith("variant") or (how == "identifier" and kind == "SampleGroup"):
                counts[kind][2] += 1
            else:
                counts[kind][3] += 1
                not_typed_codes.append((kind, code, how))
                continue
            if kind == "SampleGroup":
                desc = reg_rows.get("SampleGroupType", {}).get(code, "")
                rows_by_page["sample-groups"].append((kind, code, its, how, desc))
                continue
            if kind == "Box":
                page = page_of(its[0]) if its else "other-boxes"
            else:
                page = KIND_PAGE[kind]
            rows_by_page[page].append((kind, code, its, how, ""))
    return dict(kinds=kinds, not_registered=not_registered, spec_only=spec_only, tables=tables, registered=registered,
                typed_boxes=typed_boxes, counts=counts, not_typed_codes=not_typed_codes, rows_by_page=rows_by_page, by_kind=by_kind, enum_map=enum_map)


def carrying(enum_name: str):
    for it in ITEMS:
        for f in it.fields:
            if re.search(r"\b" + enum_name + r"\b", f.ty):
                return it, f
    return None


def box_row(kind, code, its, how, desc, m):
    nr = m["not_registered"].get((kind, code))
    notes = []
    if code in m["spec_only"]:
        notes.append("typed from the specification only, no real file")
    if nr:
        notes.append("in no MP4RA table")
    it = its[0]
    if how.startswith("variant"):
        var = how.split(":", 1)[1]
        car = carrying(it.name)
        fields = (f"selects the layout of {link(car[0])} (`{car[1].name}`)" if car else "no fields: names the type")
        what = f"**{md_escape(humanize(var))}**<br>value `{it.name}::{var}` of {link(it)}<br>identifier" + ("<br>" + md_escape("; ".join(notes)) if notes else "")
        return f"| {cell_code(code)} | {what}<br><sub>{md_escape(standards_of(it))}</sub> | {fields} |"
    if it.deprecated:
        notes.append("type deprecated")
    tn = typing_note(it)
    if tn:
        notes.append(tn)
    tcell = " / ".join(link(i) for i in its)
    what = f"**{md_escape(box_name(it))}**<br>{tcell}<br>{rw(it)}" + (" · " + md_escape("; ".join(notes)) if notes else "")
    return f"| {cell_code(code)} | {what}<br><sub>{md_escape(standards_of(it))}</sub> | {fields_cell(it)} |"


HEADER = "| Code | What it is, standard | Fields |\n|---|---|---|"


def render(m):
    out: dict[str, str] = {}
    counts = m["counts"]
    tot = [sum(counts[k][i] for k in KIND_ORDER) for i in range(4)]
    reg_rows = sum(t["rows"] for t in m["tables"])
    reg_typed = sum(t["rows"] - len(t["held"]) - len(t["unheld"]) - len(t["na"]) for t in m["tables"])
    reg_na = sum(len(t["na"]) for t in m["tables"])
    reg_unheld = sum(len(t["unheld"]) for t in m["tables"])
    nots = len(m["not_registered"])
    m["totals"] = dict(structs=tot[1], idents=tot[2], notyped=tot[3], entries=tot[0], reg_rows=reg_rows, reg_typed=reg_typed, reg_na=reg_na, reg_unheld=reg_unheld, nots=nots)
    tb = len(m["typed_boxes"])

    def gen(name, body):
        return f"<!-- BEGIN GENERATED: {name} ({SCRIPT}) -->\n{body.rstrip()}\n<!-- END GENERATED: {name} -->\n"

    # index
    t = ["# ISO BMFF, QuickTime and HEIF box reference", "",
         "What the [`isobmff`][crate-readme] crate types: every box, sample entry, item property, sample group and codec configuration record, "
         "with its four-character code, Rust type, fields and standard. Generated from the crate's source; do not edit by hand "
         f"(`python3 {SCRIPT}`, checked by `--check` in CI).", ""]
    body = []
    body.append("## Totals")
    body.append("")
    body.append(f"- **{tot[1]}** four-character codes are *structures*: a Rust type parses and writes the box, entry, property or group, field by field.")
    body.append(f"- **{tot[2]}** are *identifiers*: a value of a typed enum (a brand, a handler type, a scheme, an item or grouping type) that names something, with no body of its own.")
    body.append(f"- {tot[3]} listed in the coverage tables are *not typed* by anything the generator can find; [the not-typed page][not_typed] says which and why.")
    body.append(f"- The MP4 Registration Authority publishes {reg_rows} codes in {len(m['tables'])} tables. {reg_typed} of those rows are typed by the crate, {reg_na} are not ISOBMFF structures (reserved, removed) "
                f"and {reg_unheld} are defined by documents this repository does not hold. {nots} more typed codes are in no table (a vendor or specification-only code), and a few codes play two roles "
                f"(a box that is also a QuickTime atom), so the {tot[0]} entries below are counted per role.")
    body.append(f"- {tb} box types are in `isobmff::coverage::TYPED_BOXES`, each with a parse proof (`tests/it/coverage.rs`): the 167 of ISO/IEC 14496-12:2026, `iods` and the spec-only boxes.")
    body.append(f"- {len(m['spec_only'])} codes are typed from the specification alone, because no real file carrying them was available: "
                + ", ".join(f"`{c}`" for c in sorted(m["spec_only"])) + ".")
    body.append("")
    body.append("| What | Entries | Structures | Identifiers | Not typed |")
    body.append("|---|---|---|---|---|")
    for kind in KIND_ORDER:
        c = counts[kind]
        body.append(f"| {plural(kind)} | {c[0]} | {c[1]} | {c[2]} | {c[3]} |")
    body.append(f"| **all** | **{tot[0]}** | **{tot[1]}** | **{tot[2]}** | **{tot[3]}** |")
    body.append("")
    body.append("*Structures* are named by the type that parses them, found from the crate's own sample-entry and box dispatch, its macros and its documentation. "
                "*Identifiers* are enum values (a variant of the item-type, grouping-type or reference-type enum, a brand, a handler type) and are listed with the structure that carries them where there is one.")
    body.append("")
    body.append("## Pages")
    body.append("")
    body.append("| Page | Covers | Rows |")
    body.append("|---|---|---|")
    for slug, title, blurb in PAGES:
        if slug == "not-typed":
            n = sum(len(t["held"]) + len(t["unheld"]) + len(t["na"]) for t in m["tables"])
        else:
            n = len(m["rows_by_page"].get(slug, []))
        body.append(f"| [{title}][{slug.replace('-', '_')}] | {blurb} | {n} |")
    body.append("")
    body.append("## What \"typed\" means here")
    body.append("")
    body.append("- Fields are shown as `name`: Rust type, the type linked where it is one of the crate's. Fields that only carry what an exact round trip needs "
                "(reserved bits, `bits`, `trailing` bytes, `order`) come last, in small type, after *round trip*: ignore them when reading a layout. "
                "A struct whose fields are private lists its accessors with their return types instead.")
    body.append("- A box is typed when the crate parses it into a Rust struct whose public fields are the box's syntax elements and writes it back byte for byte. "
                "A field of type `Vec<u8>` or `&[u8]` is kept as bytes because the standard leaves it to another specification (a codec bitstream, a private payload); "
                "a row whose note says *payload kept as bytes* has no typed fields beyond the box header.")
    body.append("- *Read/write*: `read + write` means the type implements `Parse` (or `ParseWith`, or an inherent parse function) and `Serialize` (or an inherent writer); "
                "*via parent* means it is read and written as part of the box that contains it.")
    body.append("- *Typed from the specification only*: no real file with the code was found, so the type is checked against the clause and a hand-built box only. "
                "The evidence for the other codes is in [`isobmff/docs/COVERAGE.md`](../isobmff/docs/COVERAGE.md).")
    body.append("- The Rust type links go to docs.rs at the latest published `isobmff`; a type added since the last release is not there yet.")
    out["MP4-BOXES.md"] = "\n".join(t) + "\n" + gen("mp4-boxes-index", "\n".join(body))

    for slug, title, blurb in PAGES:
        if slug in ("not-typed",):
            continue
        rows = m["rows_by_page"].get(slug, [])
        lines = [f"# {title}", "", f"{blurb} Generated: see the [index][index].", ""]
        b = []
        if slug == "identifiers":
            for kind in IDENT_KINDS:
                rr = [r for r in rows if r[0] == kind]
                if not rr:
                    continue
                enum = IDENT_ENUM.get(kind)
                b.append(f"## {plural(kind).capitalize()} ({len(rr)})")
                b.append("")
                if enum:
                    b.append(f"Typed as [`{enum}`]({DOCS_RS}/registered/enum.{enum}.html) (`Other` carries any code not listed; it round-trips).")
                    b.append("")
                b.append("| Code | Meaning | Standard |\n|---|---|---|")
                for _, code, _, _, desc in rr:
                    d, std = desc, ""
                    mm = re.match(r"(.*?)\s*\(([^()]*)\)\s*$", desc)
                    if mm:
                        d, std = mm.group(1), mm.group(2)
                    nr = m["not_registered"].get((kind, code))
                    b.append(f"| {cell_code(code)} | {md_escape(d)}{' (not in any MP4RA table)' if nr else ''} | {md_escape(std)} |")
                b.append("")
        elif slug == "sample-groups":
            b.append(f"## Grouping types ({len(rows)})")
            b.append("")
            b.append(f"Identified by [`SampleGroupType`]({DOCS_RS}/registered/enum.SampleGroupType.html); a group's entry is typed where a type is named below.")
            b.append("")
            b.append("| Code | What it is, standard | Fields |\n|---|---|---|")
            for kind, code, its, how, desc in rows:
                d, std = desc, ""
                mm = re.match(r"(.*?)\s*\(([^()]*)\)\s*$", desc)
                if mm:
                    d, std = mm.group(1), mm.group(2)
                extra = "<br>typed from the specification only, no real file" if code in m["spec_only"] else ""
                if its and how == "type":
                    it = its[0]
                    b.append(f"| {cell_code(code)} | **{md_escape(d)}**<br>{link(it)}<br>{rw(it)}{extra}<br><sub>{md_escape(std)}</sub> | {fields_cell(it)} |")
                elif its and how.startswith("variant"):
                    var = how.split(":", 1)[1]
                    b.append(f"| {cell_code(code)} | **{md_escape(d)}**<br>value `{its[0].name}::{var}` of {link(its[0])}<br>identifier{extra}<br><sub>{md_escape(std)}</sub> | selects the layout of the entry |")
                else:
                    b.append(f"| {cell_code(code)} | **{md_escape(d)}**<br>identifier{extra}<br><sub>{md_escape(std)}</sub> | the entry is read through the group-description box |")
            b.append("")
        else:
            by_kind_rows = defaultdict(list)
            for r in rows:
                by_kind_rows[r[0]].append(r)
            multi = len(by_kind_rows) > 1
            for kind in KIND_ORDER:
                rr = by_kind_rows.get(kind)
                if not rr:
                    continue
                if multi:
                    b.append(f"## {plural(kind).capitalize()} ({len(rr)})")
                    b.append("")
                else:
                    b.append(f"{len(rr)} {plural(kind)}.")
                    b.append("")
                b.append(HEADER)
                for kind_, code, its, how, desc in sorted(rr, key=lambda r: r[1].lower()):
                    b.append(box_row(kind_, code, its, how, desc, m))
                b.append("")
        out[f"mp4-boxes/{slug}.md"] = "\n".join(lines) + gen("mp4-boxes-" + slug, "\n".join(b))

    nt = ["# What is held but not typed", "",
          "Every MP4RA code the crate does not type, from the pinned partition in `isobmff::coverage::mp4ra`. "
          f"Generated: see the [index][index].", ""]
    b = []
    if m["not_typed_codes"]:
        b += ["## Listed as typed, but nothing parses them", "",
              "The coverage tables count these codes, but no type in the crate reads or writes a box of this code: an entry or box of this type stays an opaque `Unknown` value with its bytes kept. "
              "They are not counted as typed anywhere in these pages.", "", "| Code | Role | Where the code appears |", "|---|---|---|"]
        for kind, code, how in sorted(m["not_typed_codes"], key=lambda r: r[1].lower()):
            where = "only in the coverage table" if how == "identifier" else "named in module " + how[7:].replace(",", ", ") + ", where no type reads it"
            where = PROTECTED_ENTRY_NOTE.get(code, where)
            b.append(f"| {cell_code(code)} | {KIND_LABEL[kind]} | {where} |")
        b.append("")
    b += ["## MP4 Registration Authority codes the crate does not type", "", "| MP4RA table | Codes | Typed | Held, not typed | Not held | Not an ISOBMFF structure |", "|---|---|---|---|---|---|"]
    for t_ in m["tables"]:
        typed = t_["rows"] - len(t_["held"]) - len(t_["unheld"]) - len(t_["na"])
        b.append(f"| `{t_['csv']}` | {t_['rows']} | {typed} | {len(t_['held'])} | {len(t_['unheld'])} | {len(t_['na'])} |")
    b.append("")
    b.append("*Held, not typed*: the defining document is held and the crate does not type the code yet. "
             "*Not held*: the defining document is not held, so the code is pinned as untyped rather than implemented from memory. "
             "*Not an ISOBMFF structure*: reserved, removed, or not a box.")
    b.append("")
    for t_ in m["tables"]:
        if not (t_["held"] or t_["unheld"] or t_["na"]):
            continue
        b.append(f"## `{t_['csv']}`")
        b.append("")
        if t_["held"]:
            b.append("Held, not typed: " + ", ".join(f"`{c}`" for c in t_["held"]) + ".")
            b.append("")
        if t_["unheld"]:
            b.append("Not held: " + ", ".join(f"`{c}`" for c in t_["unheld"]) + ".")
            b.append("")
        if t_["na"]:
            b.append("Not an ISOBMFF structure:")
            b.append("")
            for c, r in t_["na"]:
                b.append(f"- `{c}`: {md_escape(r.replace(chr(92) + chr(34), chr(34)))}")
            b.append("")
    out["mp4-boxes/not-typed.md"] = "\n".join(nt) + "\n" + gen("mp4-boxes-not-typed", "\n".join(b))
    return out


def splice_block(text: str, name: str, block: str) -> str:
    m = re.search(r"(<!-- BEGIN GENERATED: " + re.escape(name) + r"[^>]*-->\n).*?(<!-- END GENERATED: " + re.escape(name) + r" -->)", text, re.S)
    if not m:
        raise SystemExit(f"missing GENERATED markers for {name}")
    return text[: m.end(1)] + block + "\n" + text[m.start(2) :]


def main():
    m = build()
    base = BLOB + "isobmff/docs/"
    mods = [("index", "BOXES.md")] + [(sl.replace("-", "_"), f"boxes/{sl}.md") for sl, _, _ in PAGES]
    defs = {"crate-readme": BLOB + "isobmff/README.md"}
    defs.update({name: base + rel for name, rel in mods})
    def_block = "\n".join(f"[{name}]: {defs[name]}" for name in sorted(defs))
    nav = ("[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · "
           + " · ".join(f"[{'Index' if sl == 'index' else PAGE_TITLE[next(s for s, t, _ in PAGES if s.replace('-', '_') == sl)]}][{sl}]" for sl, _ in mods))
    outs = {}
    for k, v in render(m).items():
        key = "isobmff/docs/BOXES.md" if k == "MP4-BOXES.md" else "isobmff/docs/" + k.replace("mp4-boxes/", "boxes/")
        v = v.replace("(../isobmff/docs/COVERAGE.md)", "(" + base + "COVERAGE.md)")
        v = v.replace("\n\n", "\n\n" + nav + "\n\n", 1)
        outs[key] = v.rstrip("\n") + "\n\n" + def_block + "\n"
    counts = m["counts"]
    tt = m["totals"]
    rows = ["| Area | Codes | Fields, types, standards |", "|---|---|---|"]
    for slug, title, _ in PAGES:
        if slug == "not-typed":
            continue
        n = len(m["rows_by_page"].get(slug, []))
        rows.append(f"| {title} | {n} | [boxes/{slug}.md][{slug.replace('-', '_')}] |")
    blurb = (f"**{tt['structs']}** four-character codes are typed as structures (a Rust type parses and writes the box field by field) and **{tt['idents']}** as identifiers "
             f"(values of a typed enum: brands, handler types, item and grouping types). {tt['notyped']} listed in the coverage tables are not typed by anything. "
             f"Of the {tt['reg_rows']} codes the MP4 Registration Authority publishes, {tt['reg_typed']} are typed, {tt['reg_na']} are not ISOBMFF structures and {tt['reg_unheld']} "
             f"are defined by documents this repository does not hold; {tt['nots']} typed codes are in no registry table. "
             f"A field kept as bytes is shown with its type. Rust type, fields and standard clause for each code, generated from the source: "
             f"[BOXES.md][index].\n\n" + "\n".join(rows))
    rp = TARGET / "isobmff" / "README.md"
    outs["isobmff/README.md"] = splice_block(rp.read_text(encoding="utf-8"), "mp4-boxes-readme", blurb)
    rs = ["//! Generated by `tools/gen-mp4-boxes-doc.py`; do not edit.", "//!",
          "//! The reference pages of the typed boxes, built into the documentation so they read on docs.rs.", ""]
    for name, f in mods:
        rs += ['#[doc = include_str!("../docs/rustdoc-links.md")]', f'#[doc = include_str!("../docs/{f}")]', f"pub mod {name} {{}}", ""]
    outs["isobmff/src/pages.rs"] = "\n".join(rs)
    links = ["[crate-readme]: crate"] + [f"[{name}]: crate::pages::{name}" for name, _ in mods]
    outs["isobmff/docs/rustdoc-links.md"] = "\n".join(sorted(links)) + "\n"
    stale = []
    for rel, new in outs.items():
        path = TARGET / rel
        old = path.read_text(encoding="utf-8") if path.exists() else ""
        if old == new:
            continue
        if ARGS.check:
            stale.append(rel)
            diff = difflib.unified_diff(old.splitlines(), new.splitlines(), f"{rel} (committed)", f"{rel} (generated)", lineterm="", n=1)
            print("\n".join(list(diff)[:40]), file=sys.stderr)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(new, encoding="utf-8")
            print(f"wrote {rel}")
    if stale:
        print(f"\ngen-mp4-boxes-doc: stale: {', '.join(stale)}\nRun `python3 {SCRIPT}` and commit the result.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except GenError as e:
        print(f"gen-mp4-boxes-doc: {e}", file=sys.stderr)
        sys.exit(2)
