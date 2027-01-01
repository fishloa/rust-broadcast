#!/usr/bin/env python3
"""Generate dvb-si/docs/{TYPES,TABLES,DESCRIPTORS,...}.md from the dvb-si source.

The tables and descriptors are read from the same `declare_*!` lists the crate dispatches
with, through the loaders of `tools/gen-dvbsi-coverage.py` (they read the public source
only; the private allocation list that script also uses is not needed here). Fields,
read and write paths come from the lexical reader in `typed_rustsrc.py`: rustdoc JSON
needs a nightly toolchain, which CI does not install.

    python3 tools/gen-dvbsi-types-doc.py           # rewrite the pages
    python3 tools/gen-dvbsi-types-doc.py --check   # exit 1 with a diff if a page is stale
"""

from __future__ import annotations

import argparse
import difflib
import importlib.util
import re
import sys
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from typed_rustsrc import ROUND_TRIP, words_of, Item, field_lines, fields_cell as _fields_cell, md_escape, read_items  # noqa: E402

P = argparse.ArgumentParser()
P.add_argument("--check", action="store_true")
P.add_argument("--target-root", type=Path, default=HERE.parent)
ARGS = P.parse_args()
sys.argv = sys.argv[:1]

spec = importlib.util.spec_from_file_location("gen_dvbsi_coverage", HERE / "gen-dvbsi-coverage.py")
G = importlib.util.module_from_spec(spec)
sys.modules["gen_dvbsi_coverage"] = G
spec.loader.exec_module(G)

ROOT = G.ROOT
SRC = G.SRC
TARGET = ARGS.target_root
BLOB = "https://github.com/" + "fishloa/rust-broadcast/blob/main/"
SCRIPT = "tools/gen-dvbsi-types-doc.py"
DOCS_RS = "https://docs.rs/dvb-si/latest/dvb_si"

ITEMS = read_items(SRC)
BY_FILE: dict[tuple[Path, str], Item] = {(i.file, i.name): i for i in ITEMS}
BY_NAME: dict[str, list[Item]] = defaultdict(list)
for _i in ITEMS:
    BY_NAME[_i.name].append(_i)


def find(ty: str, f: Path) -> Item | None:
    it = BY_FILE.get((f, ty))
    if it:
        return it
    c = BY_NAME.get(ty)
    return c[0] if c else None


def mod_path(it: Item) -> str:
    return it.module


def link(it: Item) -> str:
    kind = "struct" if it.kind == "struct" else "enum"
    path = "/".join(it.module.split("::"))
    return f"[`{it.name}`]({DOCS_RS}/{path}/{kind}.{it.name}.html)"


def url_of(name: str) -> str | None:
    c = BY_NAME.get(name)
    if not c:
        return None
    it = c[0]
    kind = "struct" if it.kind == "struct" else "enum"
    return f"{DOCS_RS}/{'/'.join(it.module.split('::'))}/{kind}.{it.name}.html"


def fields_cell(it: Item) -> str:
    return _fields_cell(it, url_of)


# `Vec<u8>` fields that are lists of one-byte codes, not an uninterpreted run.
CODE_LISTS = {"audio_profile_level_indications"}


def opaque_fields(it: Item) -> list[str]:
    return [f.name for f in it.fields if f.opaque and not f.deprecated and f.name not in CODE_LISTS and not ROUND_TRIP.match(f.name)]


def rw(it: Item) -> str:
    if it.read and it.write:
        return "read + write"
    return "read" if it.read else ("write" if it.write else "-")


ACRONYMS = {"Hevc": "HEVC", "Vvc": "VVC", "Evc": "EVC", "Avc": "AVC", "Mpeg": "MPEG", "Mpeg2": "MPEG-2", "Av1": "AV1", "Ac3": "AC-3", "Ac4": "AC-4",
            "Eac3": "E-AC-3", "Dts": "DTS", "Aac": "AAC", "Ait": "AIT", "Sat": "SAT", "Nit": "NIT", "Sdt": "SDT", "Eit": "EIT", "Pmt": "PMT",
            "Pat": "PAT", "Cat": "CAT", "Tdt": "TDT", "Tot": "TOT", "Bat": "BAT", "Rst": "RST", "Ip": "IP", "Mac": "MAC", "Ssu": "SSU", "Drc": "DRC",
            "Tva": "TVA", "Mpegh3d": "MPEG-H 3D", "Af": "AF", "Mpeg2": "MPEG-2", "Mpeg4": "MPEG-4", "Avs2": "AVS2", "Avs3": "AVS3", "3d": "3D", "Tuwa": "T/UWA", "Ipv6": "IPv6", "Ipv4": "IPv4", "Dvb": "DVB", "Hrd": "HRD", "Jxs": "JXS", "Lcevc": "LCEVC", "Ca": "CA", "Es": "ES", "Id": "ID", "Rnt": "RNT"}


def humanize(rust: str) -> str:
    out = [ACRONYMS.get(w, w) for w in words_of(rust)]
    return " ".join([out[0]] + [w if w.isupper() or w in ACRONYMS.values() else w.lower() for w in out[1:]])


HEAD_COUNT: dict[str, int] = defaultdict(int)


def clean_head(head: str) -> str:
    head = re.sub(r"\(\)", "", head).replace("_", " ").strip()
    head = re.sub(r"\s*\([A-Z0-9]{2,6}\)$", "", re.sub(r"\s+", " ", head))
    words = head.split(" ")
    fixed = {"ipv6": "IPv6", "ipv4": "IPv4", "mac": "MAC", "ip": "IP", "ssu": "SSU", "isp": "ISP", "uri": "URI", "ca": "CA"}
    out = [words[0][:1].upper() + words[0][1:]]
    for w in words[1:]:
        out.append(fixed.get(w.lower(), w.lower() if re.fullmatch(r"[A-Z]?[a-z]+", w) else w))
    return " ".join(out)


def name_of(i) -> str:
    head = G.module_doc(i.module).split(" — ", 1)[0].strip()
    n = clean_head(head)
    if not n or len(n) > 60 or HEAD_COUNT[n] > 1 or re.search(r"\bbodies\b|descriptors$", n):
        n = humanize(i.rust_type)
    return n


def cite_of(i) -> str:
    return G.citation(G.module_doc(i.module)).replace("\\|", "|")


def row(code: str, i, extra_note: str = "", name_override: str | None = None) -> str:
    it = find(i.rust_type, i.module)
    notes = []
    if i.status == G.BYTES:
        notes.append("body as bytes")
    if i.note:
        notes.append(i.note)
    if extra_note:
        notes.append(extra_note)
    name = md_escape(name_override or name_of(i))
    std = md_escape(cite_of(i))
    if it is None:
        return f"| {code} | **{name}**<br>`{i.rust_type}`<br><sub>{std}</sub>{('<br>' + md_escape('; '.join(notes))) if notes else ''} | not read by the generator |"
    if it.deprecated:
        notes.append("type deprecated")
    ob = opaque_fields(it)
    if ob:
        notes.append("bytes kept: " + ", ".join(f"`{n}`" for n in ob))
    what = f"**{name}**<br>{link(it)}<br>{rw(it)}" + ((" · " + md_escape("; ".join(notes))) if notes else "") + f"<br><sub>{std}</sub>"
    return f"| {code} | {what} | {fields_cell(it)} |"


def code_of(i) -> str:
    lo, hi = i.ranges[0] if len(i.ranges) == 1 else (None, None)
    if lo is None:
        return ", ".join(G.fmt_code(a, b) for a, b in i.ranges)
    return G.fmt_code(lo, hi)


def gen(name: str, body: str) -> str:
    return f"<!-- BEGIN GENERATED: {name} ({SCRIPT}) -->\n{body.rstrip()}\n<!-- END GENERATED: {name} -->\n"


def sort_key(i):
    return (i.ranges[0][0], i.rust_type)


def table_page(title, intro, header, rows):
    return "\n".join([f"# {title}", "", intro, ""]) + "\n" + gen(title.lower().replace(" ", "-"), "\n".join([header] + rows))


H_TABLE = "| table_id | What it is, standard | Fields |\n|---|---|---|"
H_DESC = "| Tag | What it is, standard | Fields |\n|---|---|---|"
H_EXT = "| Extension tag | What it is, standard | Fields |\n|---|---|---|"


def carousel_items():
    out = []
    for it in ITEMS:
        if it.module.split("::")[0] == "carousel" and (it.read or it.write):
            out.append(it)
    return sorted(out, key=lambda i: (i.module, i.name))


def label_enums():
    names = set()
    for f in sorted(SRC.rglob("*.rs")):
        t = f.read_text(encoding="utf-8")
        names.update(re.findall(r"impl_spec_display!\(\s*(\w+)", t))
        names.update(re.findall(r"^\s*pub enum (\w+): \w+(?: &| =|, name\(| \{)", t, re.M))
        for m in re.finditer(r"^impl (\w+) \{(.*?)^\}", t, re.S | re.M):
            if re.search(r"pub (?:const )?fn name\(&?self\)", m.group(2)):
                names.add(m.group(1))
    out = []
    for it in ITEMS:
        if it.kind == "enum" and it.name in names and it.variants:
            out.append(it)
    return sorted(out, key=lambda i: (i.module, i.name))


def build():
    tables = G.load_tables()
    descriptors, private = G.load_descriptors()
    G.load_registry_optins(private)
    ext = G.load_extension_bodies()
    mpeg2ext = G.load_mpeg2_extension()
    ait = G.load_ait()
    scoped = G.load_scoped()
    dii = G.load_carousel_descriptors()
    G.apply_partial(descriptors + ext + private)
    return tables, descriptors, private, ext, mpeg2ext, ait, scoped, dii


def splice_block(text: str, name: str, block: str) -> str:
    m = re.search(r"(<!-- BEGIN GENERATED: " + re.escape(name) + r"[^>]*-->\n).*?(<!-- END GENERATED: " + re.escape(name) + r" -->)", text, re.S)
    if not m:
        raise SystemExit(f"missing GENERATED markers for {name}")
    return text[: m.end(1)] + block + "\n" + text[m.start(2) :]


def main():
    tables, descriptors, private, ext, mpeg2ext, ait, scoped, dii = build()
    for i in tables + descriptors + private + ext + mpeg2ext + ait + scoped + dii:
        HEAD_COUNT[clean_head(G.module_doc(i.module).split(" — ", 1)[0].strip())] += 1
    int_ = [i for i in scoped if i.namespace == "int_descriptor_tag"]
    unt = [i for i in scoped if i.namespace == "unt_descriptor_tag"]
    rnt = [i for i in scoped if i.namespace == "rnt_descriptor_tag"]
    car = carousel_items()
    enums = label_enums()
    n_all_desc = len(descriptors) + len(ext) + len(mpeg2ext) + len(ait) + len(scoped) + len(dii) + len(private)

    def typed_opaque(imps):
        n = 0
        for i in imps:
            it = find(i.rust_type, i.module)
            if i.status == G.BYTES or (it and it.fields and all(f.opaque for f in it.fields)):
                n += 1
        return n

    outs: dict[str, str] = {}

    # index
    b = ["## Totals", ""]
    b.append(f"- **{len(tables)}** table section types, dispatched by `table_id` through `declare_tables!` (`dvb_si::tables::AnyTableSection`).")
    b.append(f"- **{n_all_desc}** descriptor types in total: {len(descriptors)} by `descriptor_tag`, {len(ext)} by `descriptor_tag_extension`, "
             f"{len(mpeg2ext)} MPEG-2 extension bodies, {len(ait)} in the AIT scope, {len(int_)} in the INT scope, {len(unt)} in the UNT scope, "
             f"{len(rnt)} in the RNT scope, {len(dii)} in the data-carousel scope and {len(private)} private descriptors that a caller opts into by `private_data_specifier`.")
    b.append(f"- **{len(car)}** carousel and BIOP message types with both a read and a write path (DSM-CC sections, DSI/DII/DDB, BIOP messages, IOR).")
    b.append(f"- **{len(enums)}** coded values are typed as enums with a `name()` label and `Display` (service types, stream types, running status, charsets, linkage types, and so on).")
    b.append(f"- {typed_opaque(descriptors + ext + mpeg2ext + ait + scoped + dii + private) + typed_opaque(tables)} of the table and descriptor types hold their whole body as bytes "
             "(the standard leaves it to another specification); each is marked in its row.")
    b.append("")
    b.append("| Page | Covers | Rows |")
    b.append("|---|---|---|")
    pages = [
        ("tables", "Tables", "every `table_id` the crate parses", len(tables)),
        ("descriptors", "Descriptors", "`descriptor_tag`, `descriptor_tag_extension` and MPEG-2 extension descriptors", len(descriptors) + len(ext) + len(mpeg2ext)),
        ("scoped-descriptors", "Scoped descriptors", "AIT, INT, UNT, RNT and data-carousel descriptor namespaces", len(ait) + len(int_) + len(unt) + len(rnt) + len(dii)),
        ("private-descriptors", "Private descriptors", "descriptors valid only under a `private_data_specifier`", len(private)),
        ("carousel", "Data carousel", "DSM-CC and BIOP messages", len(car)),
        ("coded-values", "Coded values", "enums with spec labels", len(enums)),
    ]
    for slug, t, d, n in pages:
        b.append(f"| [{t}][{slug.replace('-', '_')}] | {d} | {n} |")
    b.append("| [Standards][standards] | editions implemented, counts per area | - |")
    b.append("| [Not typed][not_typed] | codes a standard allocates that are not typed yet | - |")
    b.append("")
    b.append("## What \"typed\" means here")
    b.append("")
    b.append("- A table or descriptor is typed when the crate parses it into a Rust struct whose fields are the syntax elements of the standard and writes it back byte for byte. "
             "A field marked *(bytes)* is kept as bytes, either because the standard leaves its content to another specification or because its meaning depends on a "
             "private value the caller supplies. Descriptor and section loops are typed separately and are walked with the descriptor parsers.")
    b.append("- An allocated tag the crate does not parse is not in these pages; it surfaces as an `Unknown` variant with its bytes kept. "
             "[`dvb-si`'s coverage reference][crate-readme] states what each standard allocates.")
    b.append("- *Read/write*: `Parse` and `Serialize` (or `ParseWith` for a type the caller's limits bound).")
    b.append("- Fields are shown as `name`: Rust type, linked where the type is one of the crate's. Fields that only carry what an exact round trip needs "
             "(reserved bits, `bits`, `trailing` bytes, `order`) come last, in small type, after *round trip*: ignore them when reading a layout. "
             "A struct whose fields are private lists its accessors with their return types instead.")
    b.append("- Names and clauses come from each module's own documentation; field names are those of the Rust types.")
    b.append("- Rust type links go to docs.rs at the latest published `dvb-si`; a type added since the last release is not there yet.")
    outs["DVB-SI-TYPES.md"] = (
        "# DVB-SI types: tables, descriptors, carousel and coded values\n\n"
        "What the [`dvb-si`][crate-readme] crate types: ETSI EN 300 468 Service Information, MPEG-2 PSI and the DSM-CC data carousel, "
        "with the tag, Rust type, fields and standard of each. "
        f"Generated from the crate's source; do not edit by hand (`python3 {SCRIPT}`, checked by `--check` in CI).\n\n"
        + gen("dvb-si-types-index", "\n".join(b))
    )

    # tables
    rows = [row(code_of(i), i, "typed view of the DSM-CC 0x3E range" if not i.dispatched else "") for i in sorted(tables, key=sort_key)]
    outs["dvb-si-types/tables.md"] = table_page("DVB-SI tables", f"{len(tables)} section types. Generated: see the [index][index].", H_TABLE, rows)

    # descriptors
    parts = ["\n".join([f"# DVB-SI descriptors", "", "Descriptors dispatched by tag. Generated: see the [index][index].", ""])]
    body = [f"## By `descriptor_tag` ({len(descriptors)})", "", H_DESC] + [row(code_of(i), i) for i in sorted(descriptors, key=sort_key)]
    body += ["", f"## By `descriptor_tag_extension` (under tag 0x7F, {len(ext)})", "", H_EXT] + [row(code_of(i), i) for i in sorted(ext, key=sort_key)]
    body += ["", f"## MPEG-2 extension descriptors (under tag 0x3F, {len(mpeg2ext)})", "", H_EXT] + [row(code_of(i), i) for i in sorted(mpeg2ext, key=sort_key)]
    outs["dvb-si-types/descriptors.md"] = parts[0] + "\n" + gen("dvb-si-descriptors", "\n".join(body))

    body = []
    for label, imps in (("AIT (application information table)", ait), ("INT (IP/MAC notification table)", int_), ("UNT (update notification table)", unt), ("RNT (resolution notification table)", rnt), ("Data carousel", dii)):
        body += [f"## {label} ({len(imps)})", "", H_DESC] + [row(code_of(i), i) for i in sorted(imps, key=sort_key)] + [""]
    outs["dvb-si-types/scoped-descriptors.md"] = (
        "# DVB-SI scoped descriptors\n\nDescriptor namespaces of their own: the same tag number means a different descriptor in each. "
        "Generated: see the [index][index].\n\n" + gen("dvb-si-scoped-descriptors", "\n".join(body))
    )

    rows = []
    for i in sorted(private, key=lambda i: (i.extra.get("scope", ""), i.ranges[0][0], i.rust_type)):
        rows.append(row(code_of(i), i, "scope: " + i.extra.get("scope", "")))
    outs["dvb-si-types/private-descriptors.md"] = (
        "# DVB-SI private descriptors\n\nDescriptors defined under a `private_data_specifier` (or a registration descriptor). "
        "They are parsed only when the caller opts in through `DescriptorRegistry`; the scope column says which specifier. "
        "Generated: see the [index][index].\n\n"
        + gen("dvb-si-private-descriptors", "\n".join([H_DESC.replace("| Tag |", "| Tag |")] + rows))
    )

    rows = ["| What it is | Fields |", "|---|---|"]
    for it in car:
        ob = opaque_fields(it)
        rows.append(f"| {link(it)}<br>`{it.module}`<br>{rw(it)}{' · bytes kept: ' + ', '.join(f'`{n}`' for n in ob) if ob else ''} | {fields_cell(it)} |")
    outs["dvb-si-types/carousel.md"] = (
        "# DVB-SI data carousel types\n\nDSM-CC sections, download messages and the BIOP object-carousel messages. "
        "Generated: see the [index][index].\n\n" + gen("dvb-si-carousel", "\n".join(rows))
    )

    rows = ["| Enum, module, variants |", "|---|"]
    for it in enums:
        v = ", ".join(f"`{x}`" for x in it.variants[:24]) + (" …" if len(it.variants) > 24 else "")
        rows.append(f"| {link(it)}<br>`{it.module}`, {len(it.variants)} variants<br>{v} |")
    outs["dvb-si-types/coded-values.md"] = (
        "# DVB-SI coded values\n\nEnums that name a coded value of the standard. Each has `name()` and `Display` with the standard's label; "
        "a value the standard does not allocate is kept in a catch-all variant, so it round-trips. "
        "Generated: see the [index][index].\n\n" + gen("dvb-si-coded-values", "\n".join(rows))
    )

    names = {"DVB-SI-TYPES.md": "TYPES.md", "dvb-si-types/tables.md": "TABLES.md", "dvb-si-types/descriptors.md": "DESCRIPTORS.md",
             "dvb-si-types/scoped-descriptors.md": "SCOPED-DESCRIPTORS.md", "dvb-si-types/private-descriptors.md": "PRIVATE-DESCRIPTORS.md",
             "dvb-si-types/carousel.md": "CAROUSEL.md", "dvb-si-types/coded-values.md": "CODED-VALUES.md"}
    base = BLOB + "dvb-si/docs/"
    mods = [("index", "TYPES.md")] + [(n[:-3].lower().replace("-", "_"), n) for n in list(names.values())[1:]] + [("standards", "STANDARDS.md"), ("not_typed", "NOT-TYPED.md"), ("guide", "GUIDE.md"), ("design", "DESIGN.md")]
    file_module = {f: name for name, f in mods}
    nav_files = list(names.values()) + ["STANDARDS.md", "NOT-TYPED.md"]
    defs = {"crate-readme": BLOB + "dvb-si/README.md"}
    defs.update({file_module[n]: base + n for n in nav_files})
    def_block = "\n".join(f"[{name}]: {defs[name]}" for name in sorted(defs))
    nav = ("[dvb-si on docs.rs](https://docs.rs/dvb-si) · [README][crate-readme] · "
           + " · ".join(f"[{n[:-3].replace('-', ' ').title()}][{file_module[n]}]" for n in nav_files))
    renamed = {}
    for k, v in outs.items():
        v = v.replace("\n\n", "\n\n" + nav + "\n\n", 1)
        renamed["dvb-si/docs/" + names[k]] = v.rstrip("\n") + "\n\n" + def_block + "\n"
    outs = renamed
    tlist = " · ".join(f"`{code_of(i)}` {name_of(i)}" for i in sorted(tables, key=sort_key))
    rows = ["| Area | Types | Fields, types, standards |", "|---|---|---|"]
    for slug, t, d, n in pages:
        fn = names["dvb-si-types/" + slug + ".md"]
        rows.append(f"| {t}: {d} | {n} | [{fn}][{file_module[fn]}] |")
    blurb = (f"**{len(tables)}** table sections and **{n_all_desc}** descriptors are typed: each parses into a struct whose fields are the syntax elements of the standard "
             f"and writes back byte for byte; a field kept as bytes is marked in the pages. A tag the crate does not parse comes back as an `Unknown` variant with its bytes. "
             f"Rust type, fields and standard clause for each, generated from the source: [TYPES.md][index].\n\n"
             + "\n".join(rows) + "\n\nTables: " + tlist + ".")
    rp = TARGET / "dvb-si" / "README.md"
    outs["dvb-si/README.md"] = splice_block(rp.read_text(encoding="utf-8"), "dvb-si-types-readme", blurb)
    rs = ["//! Generated by `tools/gen-dvbsi-types-doc.py`; do not edit.", "//!",
          "//! The reference pages of the typed tables and descriptors, built into the documentation so they read on docs.rs.", ""]
    for name, f in mods:
        rs += ['#[doc = include_str!("../docs/rustdoc-links.md")]', f'#[doc = include_str!("../docs/{f}")]', f"pub mod {name} {{}}", ""]
    outs["dvb-si/src/pages.rs"] = "\n".join(rs)
    outs["dvb-si/docs/rustdoc-links.md"] = "\n".join(sorted(["[crate-readme]: crate"] + [f"[{name}]: crate::pages::{name}" for name, _ in mods])) + "\n"
    stale = []
    for rel, new in outs.items():
        path = TARGET / rel
        old = path.read_text(encoding="utf-8") if path.exists() else ""
        if old == new:
            continue
        if ARGS.check:
            stale.append(rel)
            print("\n".join(list(difflib.unified_diff(old.splitlines(), new.splitlines(), f"{rel} (committed)", f"{rel} (generated)", lineterm="", n=1))[:40]), file=sys.stderr)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(new, encoding="utf-8")
            print(f"wrote {rel}")
    if stale:
        print(f"\ngen-dvbsi-types-doc: stale: {', '.join(stale)}\nRun `python3 {SCRIPT}` and commit the result.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except G.GenError as e:
        print(f"gen-dvbsi-types-doc: {e}", file=sys.stderr)
        sys.exit(2)
