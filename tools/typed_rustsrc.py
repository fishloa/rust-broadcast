"""A small lexical reader of the public type declarations in a crate's source.

Shared by `gen-mp4-boxes-doc.py` and `gen-dvbsi-types-doc.py`. It reads `pub struct`
and `pub enum` items with their doc comments, public fields and variants, and the
`Parse`/`ParseWith`/`Serialize` impls, from non-test source only. Pure Python,
no cargo, no nightly: rustdoc JSON needs a nightly toolchain, which CI does not
install, and the crates' declarations are plain enough for a lexer.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path

BYTES_TYPES = re.compile(r"^(?:Vec<u8>|&'a \[u8\]|&'static \[u8\]|Bytes|Cow<'a, \[u8\]>|Box<\[u8\]>|\[u8\])$")


@dataclass
class Field:
    name: str
    ty: str
    doc: str
    deprecated: bool = False

    @property
    def opaque(self) -> bool:
        return bool(BYTES_TYPES.match(self.ty.replace(" ", "").replace("&'a[u8]", "&'a [u8]")))


@dataclass
class Item:
    name: str
    kind: str
    doc: str
    file: Path
    module: str
    fields: list[Field] = field(default_factory=list)
    variants: list[str] = field(default_factory=list)
    tuple_fields: list[str] = field(default_factory=list)
    private_fields: bool = False
    accessors: list[tuple[str, str]] = field(default_factory=list)
    read: bool = False
    write: bool = False
    line: int = 0
    deprecated: bool = False


def blank_test_modules(text: str) -> str:
    out = []
    i = 0
    pat = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
    while True:
        m = pat.search(text, i)
        if not m:
            out.append(text[i:])
            break
        out.append(text[i : m.start()])
        depth = 0
        j = m.end() - 1
        while j < len(text):
            c = text[j]
            if c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    break
            elif c == '"':
                j += 1
                while j < len(text) and text[j] != '"':
                    j += 2 if text[j] == "\\" else 1
            elif c == "/" and text.startswith("//", j):
                while j < len(text) and text[j] != "\n":
                    j += 1
            j += 1
        out.append("\n" * text.count("\n", m.start(), j + 1))
        i = j + 1
    return "".join(out)


def match_close(text: str, start: int, open_c: str, close_c: str) -> int:
    depth = 0
    j = start
    while j < len(text):
        c = text[j]
        if c == open_c:
            depth += 1
        elif c == close_c:
            depth -= 1
            if depth == 0:
                return j
        elif c == '"':
            j += 1
            while j < len(text) and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
        elif c == "/" and text.startswith("//", j):
            while j < len(text) and text[j] != "\n":
                j += 1
        elif c == "'" and j + 2 < len(text) and text[j + 2] == "'":
            j += 2
        j += 1
    return len(text) - 1


def split_top(body: str) -> list[str]:
    parts, depth, cur = [], 0, []
    i = 0
    while i < len(body):
        c = body[i]
        if c == "/" and body.startswith("//", i):
            j = body.find("\n", i)
            j = len(body) if j == -1 else j
            cur.append(body[i:j])
            i = j
            continue
        if c == '"':
            j = i + 1
            while j < len(body) and body[j] != '"':
                j += 2 if body[j] == "\\" else 1
            cur.append(body[i : j + 1])
            i = j + 1
            continue
        if c in "<([{":
            depth += 1
        elif c in ">)]}":
            if not (c == ">" and i > 0 and body[i - 1] in "-="):
                depth -= 1
        if c == "," and depth == 0:
            parts.append("".join(cur))
            cur = []
        else:
            cur.append(c)
        i += 1
    if "".join(cur).strip():
        parts.append("".join(cur))
    return parts


def clean_doc(lines: list[str]) -> str:
    doc = " ".join(l for l in lines).strip()
    doc = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", doc)
    doc = re.sub(r"\[`?([^\]`]+)`?\]", r"`\1`", doc)
    return re.sub(r"\s+", " ", doc)


ATTRIBUTE = re.compile(r'#\[(?:[^\[\]"]|"(?:[^"\\]|\\.)*"|\[[^\]]*\])*\]', re.S)


def one_line_attributes(text: str) -> str:
    """Attributes that span lines, joined onto their first line (line count kept)."""
    return ATTRIBUTE.sub(lambda m: re.sub(r"\s*\n\s*", " ", m.group(0)) + "\n" * m.group(0).count("\n"), text)


def parse_chunk(chunk: str):
    docs, rest = [], []
    dep = False
    for line in chunk.splitlines():
        s = line.strip()
        if s.startswith("///"):
            docs.append(s[3:].strip())
        elif s.startswith("#[deprecated"):
            dep = True
        elif s.startswith("#[") or s.startswith("//"):
            continue
        else:
            rest.append(s)
    return clean_doc(docs), " ".join(rest).strip(), dep


def module_of(path: Path, src: Path) -> str:
    rel = path.relative_to(src)
    parts = list(rel.with_suffix("").parts)
    if parts[-1] == "mod":
        parts = parts[:-1]
    return "::".join(parts)


def deprecated_before(body: str, at: int) -> bool:
    """Whether the attributes and doc comments directly above `at` hold `#[deprecated]`."""
    for line in reversed(body[:at].splitlines()):
        s = line.strip()
        if s.startswith("#[deprecated"):
            return True
        if s and not s.startswith(("#[", "//")):
            return False
    return False


def read_items(src: Path, skip_dirs: tuple[str, ...] = ("tests", "coverage")) -> list[Item]:
    items: list[Item] = []
    impl_read: set[str] = set()
    impl_write: set[str] = set()
    inh_read: set[str] = set()
    inh_write: set[str] = set()
    inh_acc: dict[str, list[tuple[str, str]]] = {}
    for f in sorted(src.rglob("*.rs")):
        rel = f.relative_to(src)
        if any(p in skip_dirs for p in rel.parts[:-1]) or f.name in ("tests.rs",) or f.stem.endswith("_tests"):
            continue
        text = one_line_attributes(blank_test_modules(f.read_text(encoding="utf-8")))
        mod = module_of(f, src)
        for m in re.finditer(
            r"impl(?:<[^>{]*>)?\s+(?!serde::)(?:[\w:]+::)?(Parse|ParseWith|Serialize)(?:<[^>{]*>)?\s+for\s+(\w+)", text
        ):
            (impl_read if m.group(1) != "Serialize" else impl_write).add(m.group(2))
        for m in re.finditer(r"^impl_h222_descriptor!\(\s*(\w+)", text, re.M):
            impl_read.add(m.group(1))
            impl_write.add(m.group(1))
        for m in re.finditer(r"^impl(?:<[^>{]*>)?\s+(\w+)(?:<[^>{]*>)?\s*(?:where[^{]*)?\{", text, re.M):
            end = match_close(text, m.end() - 1, "{", "}")
            body = text[m.end() : end]
            for am in re.finditer(r"pub (?:const )?fn (\w+)\(\s*&?self\s*\)\s*->\s*([^{]+?)\s*(?:where\b[^{]*)?(?=\{)", body):
                if not re.match(r"(serialize|to_|try_to|parse|into_|write|encode|as_bytes|fmt|clone|eq|hash|len$|is_empty|name$)", am.group(1)):
                    if deprecated_before(body, am.start()):
                        continue
                    inh_acc.setdefault(m.group(1), []).append((am.group(1), re.sub(r"\s+", " ", am.group(2))))
            if re.search(r"pub (?:const )?fn parse\w*", body):
                inh_read.add(m.group(1))
            if re.search(r"pub (?:const )?fn (?:serialize\w*|write\w*|to_bytes|try_to_bytes|encode\w*)", body):
                inh_write.add(m.group(1))
        lines = text.split("\n")
        pos = 0
        offsets = []
        for l in lines:
            offsets.append(pos)
            pos += len(l) + 1
        docs: list[str] = []
        dep_item = False
        for n, line in enumerate(lines):
            s = line.strip()
            if s.startswith("///"):
                docs.append(s[3:].strip())
                continue
            if s.startswith("#[deprecated"):
                dep_item = True
                continue
            if s.startswith("#[") or s.startswith("//"):
                continue
            m = re.match(r"pub (struct|enum) (\w+)", s)
            if m:
                kind, name = m.groups()
                start = offsets[n] + line.index("pub ")
                it = Item(name, kind, clean_doc(docs), f, mod, line=n + 1, deprecated=dep_item)
                spec_enum = kind == "enum" and re.match(r"pub enum \w+: \w+(?: &| =|, name\(| \{)", s) is not None
                brace = text.find("{", start)
                paren = text.find("(", start)
                semi = text.find(";", start)
                after_name = start + len(m.group(0))
                if kind == "struct" and paren != -1 and paren < (brace if brace != -1 else 10**12) and paren < semi + 1 and text[after_name:paren].strip() in ("", "<'a>") or (kind == "struct" and paren != -1 and (semi != -1 and paren < semi) and (brace == -1 or paren < brace)):
                    end = match_close(text, paren, "(", ")")
                    for chunk in split_top(text[paren + 1 : end]):
                        _, rest, _dep = parse_chunk(chunk)
                        if rest.startswith("pub ") and not rest.startswith("pub("):
                            it.tuple_fields.append(rest[4:].strip())
                        else:
                            it.private_fields = True
                elif brace != -1 and (semi == -1 or brace < semi):
                    end = match_close(text, brace, "{", "}")
                    body = text[brace + 1 : end]
                    for chunk in split_top(body):
                        d, rest, dep = parse_chunk(chunk)
                        if not rest:
                            continue
                        if kind == "struct":
                            fm = re.match(r"pub (\w+)\s*:\s*(.+)$", rest)
                            if fm:
                                it.fields.append(Field(fm.group(1), fm.group(2).strip(), d, dep))
                            else:
                                it.private_fields = True
                        else:
                            vm = re.match(r"(?:\w+|_)(?:\s*\.\.=\s*\w+)?\s*=>\s*(\w+)" if spec_enum else r"(\w+)", rest)
                            if vm:
                                it.variants.append(vm.group(1))
                items.append(it)
            docs = []
            dep_item = False
    for it in items:
        it.read = it.name in impl_read or it.name in inh_read
        it.write = it.name in impl_write or it.name in inh_write
        it.accessors = sorted(set(inh_acc.get(it.name, [])))
    return items


def module_doc_lines(path: Path) -> str:
    out = []
    for line in path.read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if s.startswith("//!"):
            out.append(s[3:].strip())
        elif out or (s and not s.startswith("//")):
            break
    doc = " ".join(out)
    doc = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", doc)
    return re.sub(r"\s+", " ", doc)


def md_escape(s: str) -> str:
    s = re.sub(r"[,;]?\s*(?:see\s+)?`?private/[^\s`;)|]*`?", "", s)
    return s.replace("|", "\\|")


ROUND_TRIP = re.compile(r"^(?:reserved\w*|bits|trailing|order)$")
VARIANTS_SHOWN = 14
WRAP_AT = 40
TYPE_WORD = re.compile(r"\b([A-Z][A-Za-z0-9]*)\b")


def render_type(ty: str, url_of) -> str:
    ty = re.sub(r"(?:\b\w+::)+", "", re.sub(r"\s+", " ", ty).strip())
    out: list[str] = []
    pos = 0
    plain = ""
    for m in TYPE_WORD.finditer(ty):
        url = url_of(m.group(1))
        if not url:
            continue
        plain += ty[pos : m.start()]
        if plain:
            out.append("`" + plain + "`")
        out.append(f"[`{m.group(1)}`]({url})")
        plain = ""
        pos = m.end()
    plain += ty[pos:]
    if plain:
        out.append("`" + plain + "`")
    return md_escape("".join(x for x in out))


def acc_line(name: str, ty: str, url_of) -> str:
    sep = ":<br>&emsp;" if len(name) + len(ty) > WRAP_AT else ": "
    return f"`{name}()`{sep}{render_type(ty, url_of)}"


def field_lines(it: Item, url_of) -> tuple[list[str], list[str]]:
    primary: list[str] = []
    secondary: list[str] = []
    if it.fields:
        for f in it.fields:
            sep = ":<br>&emsp;" if len(f.name) + len(f.ty) > WRAP_AT else ": "
            line = f"`{f.name}`{sep}{render_type(f.ty, url_of)}" + (" (deprecated)" if f.deprecated else "")
            (secondary if ROUND_TRIP.match(f.name) else primary).append(line)
        replaced = any(f.deprecated for f in it.fields)
        primary += [
            acc_line(n, t, url_of)
            for n, t in it.accessors
            if it.private_fields or replaced or n.startswith("typed_")
        ]
    elif it.variants:
        shown = it.variants[:VARIANTS_SHOWN]
        extra = len(it.variants) - len(shown)
        primary.append("variants: " + ", ".join(f"`{v}`" for v in shown) + (f" and {extra} more" if extra else ""))
    elif it.tuple_fields:
        primary += [f"`.{n}`: {render_type(t, url_of)}" for n, t in enumerate(it.tuple_fields)]
    elif it.private_fields:
        primary += [acc_line(n, t, url_of) for n, t in it.accessors] or ["private fields, no accessors"]
    else:
        primary.append("no fields")
    return primary, secondary


def fields_cell(it: Item, url_of) -> str:
    primary, secondary = field_lines(it, url_of)
    parts = list(primary)
    if secondary:
        parts.append("<sub>round trip: " + ", ".join(secondary) + "</sub>")
    return "<br>".join(parts)


WORD = re.compile(r"[A-Z]+(?![a-z0-9])|[A-Z][a-z]*(?:\d+[a-z]?)*|\d+[a-z]?|[a-z]+")


def words_of(rust: str) -> list[str]:
    return WORD.findall(rust.replace("MpegH3d", "Mpegh3d").replace("LAvs", "Lavs").replace("ThreeGpp2", "Threegpp2").replace("ThreeGpp", "Threegpp"))
