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
from typed_rustsrc import Item, match_close, md_escape, module_doc_lines, read_items  # noqa: E402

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
    mods = sorted(LITERAL_HOME.get(code, ()))
    if mods:
        return [], "module:" + ",".join(f"`{m}`" for m in mods[:3])
    return [], "identifier"


# ------------------------------------------------------------------ item facts

BARE_CLAUSE = re.compile(r"§\s?[0-9A-Z][0-9A-Za-z.]*[0-9a-z]")
CLAUSE = re.compile(r"\(([^()]*§[^()]*)\)")
STD = re.compile(r"((?:ISO/IEC|ISO|ITU-T|ETSI|3GPP|SMPTE|DASH-IF|AOMedia|AV1|Apple|QuickTime|Dolby|DTS|Microsoft|Adobe|OMA|GoPro|W3C|IETF|RFC)[^()§;,]{0,60}?\d{2,}[^()§;,]{0,25}|Apple[^()§;]{0,50}|QuickTime[^()§;]{0,40})")


def standard_of(it: Item) -> str:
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


def plain_name(it: Item) -> str:
    d = it.doc
    if not d:
        return it.name
    d = re.split(r" \(`| — |\. |: ", d)[0]
    d = d.replace("`", "").strip(" .")
    if len(d) > 70:
        d = d[:70].rsplit(" ", 1)[0] + " …"
    return d if d else it.name


def fields_cell(it: Item) -> str:
    if it.fields:
        names = []
        for f in it.fields:
            names.append(f"`{f.name}`" + (" (bytes)" if f.opaque else "") + (" (deprecated)" if f.deprecated else ""))
        if it.private_fields and it.accessors:
            names.append("accessors: " + ", ".join(f"`{a}`" for a in it.accessors))
        return ", ".join(names)
    if it.variants:
        return "variants: " + ", ".join(f"`{v}`" for v in it.variants)
    if it.tuple_fields:
        return "(" + ", ".join(f"`{t}`" for t in it.tuple_fields) + ")"
    if it.private_fields:
        return ("accessors: " + ", ".join(f"`{a}`" for a in it.accessors)) if it.accessors else "private fields, no accessors"
    return "no fields"


def typing_note(it: Item) -> str:
    body_fields = [f for f in it.fields if f.name not in ("version", "flags")]
    if body_fields and all(f.opaque for f in body_fields):
        return "payload kept as bytes"
    ob = [f.name for f in it.fields if f.opaque]
    if ob:
        return "bytes kept: " + ", ".join(f"`{n}`" for n in ob)
    return ""


def rw(it: Item) -> str:
    return ("read" if it.read else "") + (" + write" if it.write else "") if (it.read or it.write) else "via parent"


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

    unresolved_boxes = []
    rows_by_page: dict[str, list[tuple]] = defaultdict(list)
    for kind in KIND_ORDER:
        codes = by_kind.get(kind, [])
        for code in codes:
            if kind in IDENT_KINDS:
                enum = IDENT_ENUM.get(kind)
                desc = reg_rows.get(enum, {}).get(code, "") if enum else ""
                rows_by_page["identifiers"].append((kind, code, None, "identifier", desc))
                counts[kind][0] += 1
                counts[kind][3] += 1
                continue
            its, how = resolve(kind, code, typed_boxes)
            counts[kind][0] += 1
            if kind == "SampleGroup":
                desc = reg_rows.get("SampleGroupType", {}).get(code, "")
                its2 = its
                rows_by_page["sample-groups"].append((kind, code, its2, how, desc))
                counts[kind][1 if its2 else 3] += 1
                continue
            if its:
                counts[kind][1] += 1
            elif how.startswith("module"):
                counts[kind][2] += 1
            else:
                counts[kind][3] += 1
            if kind == "Box":
                if its:
                    page = page_of(its[0])
                elif how.startswith("module"):
                    mods = how[7:].replace("`", "").split(",")
                    page = BOX_PAGE_BY_MODULE.get(mods[0], "other-boxes")
                else:
                    page = "other-boxes"
                    unresolved_boxes.append(code)
            else:
                page = KIND_PAGE[kind]
            rows_by_page[page].append((kind, code, its, how, ""))
    return dict(kinds=kinds, not_registered=not_registered, spec_only=spec_only, tables=tables, registered=registered,
                typed_boxes=typed_boxes, counts=counts, rows_by_page=rows_by_page, by_kind=by_kind, enum_map=enum_map)


def box_row(kind, code, its, how, desc, m):
    nr = m["not_registered"].get((kind, code))
    notes = []
    if code in m["spec_only"]:
        notes.append("typed from the specification only, no real file")
    if nr:
        notes.append("not in any MP4RA table")
    if its:
        it = its[0]
        if it.deprecated:
            notes.append("type deprecated")
        tn = typing_note(it)
        if tn:
            notes.append(tn)
        tcell = " / ".join(link(i) for i in its)
        std = standard_of(it)
        tail = md_escape(std) + "<br>" + rw(it) + ("; " + md_escape("; ".join(notes)) if notes else "")
        return f"| {cell_code(code)} | **{md_escape(plain_name(it))}**<br>{tcell}<br>Fields: {md_escape(fields_cell(it))}<br>{tail} |"
    where = ""
    if how.startswith("module"):
        where = "named in module " + how[7:].replace(",", ", ") + "; no type of its own"
    elif how == "identifier":
        where = "recognised identifier; no struct of its own"
    notes.insert(0, where)
    return f"| {cell_code(code)} | {md_escape(desc) if desc else '-'}<br>{md_escape('; '.join(n for n in notes if n))} |"


HEADER = "| Code | Name, Rust type, typed fields, standard and clause, read/write |\n|---|---|"


def render(m):
    out: dict[str, str] = {}
    counts = m["counts"]
    total_codes = sum(c[0] for c in counts.values())
    tb = len(m["typed_boxes"])
    nitems = len(ITEMS)
    both = sum(1 for i in ITEMS if i.read and i.write and (i.fields or i.variants or i.tuple_fields))
    notes_not_reg = len(m["not_registered"])

    def gen(name, body):
        return f"<!-- BEGIN GENERATED: {name} ({SCRIPT}) -->\n{body.rstrip()}\n<!-- END GENERATED: {name} -->\n"

    # index
    t = ["# ISO BMFF, QuickTime and HEIF box reference", "",
         "What the [`isobmff`](../isobmff/README.md) crate types: every box, sample entry, item property, sample group and codec configuration record, "
         "with its four-character code, Rust type, fields and standard. Generated from the crate's source; do not edit by hand "
         f"(`python3 {SCRIPT}`, checked by `--check` in CI).", ""]
    body = []
    body.append("## Totals")
    body.append("")
    body.append(f"- **{total_codes}** four-character codes and identifier values are typed, across {len(m['tables'])} MP4 Registration Authority tables "
                f"(`isobmff::coverage::mp4ra`, each with a proof in `tests/it/mp4ra.rs`).")
    body.append(f"- **{tb}** registry box types are in `isobmff::coverage::TYPED_BOXES`, each with a parse proof (`tests/it/coverage.rs`).")
    body.append(f"- **{nitems}** public structs and enums are declared in the crate; **{both}** of them carry fields or variants and have both a read and a write path.")
    body.append(f"- {notes_not_reg} typed codes are in no MP4RA table (a vendor or specification-only code); the pages mark each.")
    body.append(f"- {len(m['spec_only'])} codes are typed from the specification alone, because no real file carrying them was available: "
                + ", ".join(f"`{c}`" for c in sorted(m["spec_only"])) + ".")
    body.append("")
    body.append("| What | Codes typed | With a named Rust type | Named in a module | Identifier only |")
    body.append("|---|---|---|---|---|")
    for kind in KIND_ORDER:
        c = counts[kind]
        body.append(f"| {plural(kind)} | {c[0]} | {c[1]} | {c[2]} | {c[3]} |")
    tot = [sum(counts[k][i] for k in KIND_ORDER) for i in range(4)]
    body.append(f"| **all** | **{tot[0]}** | **{tot[1]}** | **{tot[2]}** | **{tot[3]}** |")
    body.append("")
    body.append("*With a named Rust type*: the type's own documentation (or `TYPED_BOXES`) names the code. "
                "*Named in a module*: the four-CC appears in that module but no type's documentation names it, so no Rust type is claimed. "
                "*Identifier only*: a value of a typed enum (brand, handler, scheme, ...) with no structure behind it.")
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
        body.append(f"| [{title}](mp4-boxes/{slug}.md) | {blurb} | {n} |")
    body.append("")
    body.append("## What \"typed\" means here")
    body.append("")
    body.append("- A box is typed when the crate parses it into a Rust struct whose public fields are the box's syntax elements and writes it back byte for byte. "
                "A field marked *(bytes)* is kept as bytes because the standard leaves it to another specification (a codec bitstream, a private payload); "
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
        lines = [f"# {title}", "", f"{blurb} Generated: see the [index](../MP4-BOXES.md).", ""]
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
            b.append("| Code | Meaning and standard, entry type, typed fields |\n|---|---|")
            for kind, code, its, how, desc in rows:
                if its:
                    it = its[0]
                    b.append(f"| {cell_code(code)} | {md_escape(desc)}<br>{link(it)}, {rw(it)}<br>Fields: {md_escape(fields_cell(it))} |")
                else:
                    extra = " (spec only)" if code in m["spec_only"] else ""
                    b.append(f"| {cell_code(code)} | {md_escape(desc)}{extra}<br>identifier; the entry is read through the group-description box |")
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
          f"Generated: see the [index](../MP4-BOXES.md).", ""]
    b = ["| MP4RA table | Codes | Typed | Held, not typed | Not held | Not an ISOBMFF structure |", "|---|---|---|---|---|---|"]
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
    page_links = [("Index", base + "BOXES.md")] + [(t, f"{base}boxes/{sl}.md") for sl, t, _ in PAGES]
    nav = ("[isobmff on docs.rs](https://docs.rs/isobmff) · [README](" + BLOB + "isobmff/README.md) · "
           + " · ".join(f"[{t}]({u})" for t, u in page_links))
    outs = {}
    for k, v in render(m).items():
        key = "isobmff/docs/BOXES.md" if k == "MP4-BOXES.md" else "isobmff/docs/" + k.replace("mp4-boxes/", "boxes/")
        v = v.replace("(../MP4-BOXES.md)", "(" + base + "BOXES.md)").replace("(mp4-boxes/", "(" + base + "boxes/")
        v = v.replace("(../isobmff/README.md)", "(" + BLOB + "isobmff/README.md)").replace("(../isobmff/docs/COVERAGE.md)", "(" + base + "COVERAGE.md)")
        v = v.replace("\n\n", "\n\n" + nav + "\n\n", 1)
        outs[key] = v
    counts = m["counts"]
    total = sum(c[0] for c in counts.values())
    held = sum(len(t["held"]) for t in m["tables"])
    unheld = sum(len(t["unheld"]) for t in m["tables"])
    rows = ["| Area | Codes | Fields, types, standards |", "|---|---|---|"]
    for slug, title, _ in PAGES:
        if slug == "not-typed":
            continue
        n = len(m["rows_by_page"].get(slug, []))
        rows.append(f"| {title} | {n} | [boxes/{slug}.md](" + base + f"boxes/{slug}.md) |")
    blurb = (f"**{total}** four-character codes and identifier values are typed, across {len(m['tables'])} MP4 Registration Authority tables; "
             f"{str(held) + ' more are held but not typed and ' if held else ''}{unheld} are defined by documents this repository does not hold. "
             f"A box is typed when it parses into a struct whose fields are its syntax elements and writes back byte for byte; "
             f"a field kept as bytes is marked in the pages. Rust type, fields and standard clause for each code, generated from the source: "
             f"[BOXES.md](" + base + "BOXES.md).\n\n" + "\n".join(rows))
    rp = TARGET / "isobmff" / "README.md"
    outs["isobmff/README.md"] = splice_block(rp.read_text(encoding="utf-8"), "mp4-boxes-readme", blurb)
    mods = [("index", "BOXES.md")] + [(sl.replace("-", "_"), f"boxes/{sl}.md") for sl, _, _ in PAGES]
    rs = ["//! Generated by `tools/gen-mp4-boxes-doc.py`; do not edit.", "//!",
          "//! The reference pages of the typed boxes, built into the documentation so they read on docs.rs.", ""]
    for name, f in mods:
        rs += [f'#[doc = include_str!("../docs/{f}")]', f"pub mod {name} {{}}", ""]
    outs["isobmff/src/reference.rs"] = "\n".join(rs)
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
