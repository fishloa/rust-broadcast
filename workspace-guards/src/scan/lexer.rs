//! The hand-written lexer `non_test_source` used before it parsed with `syn`,
//! kept only for a file `syn` cannot parse.

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Index just past the `}` matching the `{` at `start`.
fn skip_block(b: &[u8], start: usize) -> usize {
    let (mut i, mut depth) = (start, 0i32);
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut d = 1;
                i += 2;
                while i < b.len() && d > 0 {
                    if b[i..].starts_with(b"/*") {
                        d += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        d -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'r' | b'b' if is_raw_string_start(b, i) => {
                i = skip_raw_string(b, i);
                continue;
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                continue;
            }
            b'\'' => {
                // char literal ('x' or '\n') vs lifetime ('a)
                if b.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    while i < b.len() && b[i] != b'\'' {
                        i += 1;
                    }
                    i += 1;
                } else if b.get(i + 2) == Some(&b'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

pub(super) fn is_raw_string_start(b: &[u8], i: usize) -> bool {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return false;
    }
    j += 1;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    b.get(j) == Some(&b'"') && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
}

pub(super) fn skip_raw_string(b: &[u8], i: usize) -> usize {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    j += 1; // r
    let mut hashes = 0;
    while b[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    j += 1; // opening quote
    let close: Vec<u8> = std::iter::once(b'"')
        .chain(std::iter::repeat_n(b'#', hashes))
        .collect();
    while j < b.len() && !b[j..].starts_with(&close) {
        j += 1;
    }
    j + close.len()
}

const BYTE_ORDER_MARK: &str = "\u{feff}";

/// End of a leading `#![cfg(test)]` stack, when it gates the whole file.
fn inner_test_attribute_end(src: &str, matches: &impl Fn(&str) -> bool) -> Option<usize> {
    let b = src.as_bytes();
    let mut i = src
        .strip_prefix(BYTE_ORDER_MARK)
        .map_or(0, |_| BYTE_ORDER_MARK.len());
    let mut gated = false;
    loop {
        let rest = src.get(i..)?;
        let trimmed = rest.trim_start_matches(|c: char| c.is_whitespace());
        i += rest.len() - trimmed.len();
        if !b[i..].starts_with(b"#![") {
            break;
        }
        let start = i;
        let mut depth = 0i32;
        while i < b.len() {
            match b[i] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        gated |= matches(&src[start..i]);
    }
    gated.then_some(src.len())
}

/// Source with every item carrying an attribute `matches` accepts removed and
/// its line breaks kept, found with a string/comment-aware lexer: a `mod`
/// block, an out-of-line `mod …;`, a `fn`, a field, a variant or a match arm.
pub(super) fn filter(src: &str, matches: impl Fn(&str) -> bool) -> String {
    if inner_test_attribute_end(src, &matches).is_some() {
        return src.chars().filter(|c| *c == '\n').collect();
    }
    let b = src.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut slot = true;
    while i < b.len() {
        if slot && let Some(end) = attributed_item_end(src, b, i, &matches) {
            out.extend(src[i..end].chars().filter(|c| *c == '\n'));
            i = end;
            slot = true;
            continue;
        }
        if let Some(end) = skip_literal(b, i) {
            out.push_str(&src[i..end]);
            i = end;
            slot = false;
            continue;
        }
        slot =
            matches!(b[i], b'\n' | b'(' | b',' | b'{') || (slot && (b[i] == b' ' || b[i] == b'\t'));
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Index just past the comment, string, raw string or char literal starting
/// at `i`, or `None` when none starts there. A line comment ends before its
/// line break.
fn skip_literal(b: &[u8], i: usize) -> Option<usize> {
    let end = match b[i] {
        b'/' if b.get(i + 1) == Some(&b'/') => {
            i + b[i..].iter().take_while(|c| **c != b'\n').count()
        }
        b'/' if b.get(i + 1) == Some(&b'*') => skip_comment(b, i),
        b'r' | b'b' if is_raw_string_start(b, i) => skip_raw_string(b, i),
        b'"' => {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            j + 1
        }
        b'\'' => {
            let end = skip_char_literal(b, i);
            if end == i + 1 {
                return None;
            }
            end
        }
        _ => return None,
    };
    Some(end.min(b.len()))
}

/// If the line starting at `i` opens an attribute stack whose attributes
/// `matches` accepts and ends in an item, the index just past that item.
fn attributed_item_end(
    src: &str,
    b: &[u8],
    i: usize,
    matches: &impl Fn(&str) -> bool,
) -> Option<usize> {
    let mut j = i;
    let mut found = false;
    loop {
        let rest = src.get(j..)?;
        let indent = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        j += indent;
        if !b[j..].starts_with(b"#[") {
            break;
        }
        let start = j;
        let mut depth = 0i32;
        while j < b.len() {
            match b[j] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        found |= matches(&src[start..j]);
        j = skip_ws(b, j);
    }
    if !found {
        return None;
    }
    match head_kind(b, j) {
        Head::Item => item_end(b, j),
        Head::Field => arm_end(b, j).or_else(|| field_end(b, j)),
        Head::Other => arm_end(b, j).or_else(|| element_or_statement_end(b, j)),
    }
}

/// Index just past one array element, call argument or statement whose head
/// starts at `start`: the first top-level `,`, `;`, `)` or `]`. A `}` ends the
/// enclosing body and is left in place.
fn element_or_statement_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut depth = 0i32;
    while j < b.len() {
        if let Some(end) = skip_literal(b, j) {
            j = end;
            continue;
        }
        match b[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' if depth == 0 => return Some(j),
            b'}' if depth == 0 => return None,
            b')' | b']' | b'}' => depth -= 1,
            b',' | b';' if depth == 0 => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

/// What an attributed head is, judged from its first word.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    /// A declaration such as `fn`, `const NAME: Type = …` or `mod`.
    Item,
    /// A struct/union field (`name: Type`), a tuple field (`Type,`) or an enum
    /// variant: the `#[cfg(test)]` removes only it, so the rest of the
    /// enclosing struct stays scanned.
    Field,
    /// Anything else: a statement, an expression or a match arm.
    Other,
}

const ITEM_KEYWORDS: &[&[u8]] = &[
    b"fn",
    b"const",
    b"static",
    b"mod",
    b"type",
    b"use",
    b"impl",
    b"struct",
    b"enum",
    b"trait",
    b"union",
    b"extern",
    b"async",
    b"macro_rules",
];

fn head_kind(b: &[u8], start: usize) -> Head {
    let Some(head) = b.get(start..) else {
        return Head::Other;
    };
    let mut j = 0;
    if head.starts_with(b"pub") {
        j = 3;
        while head.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
            j += 1;
        }
        if head.get(j) == Some(&b'(') {
            let Some(end) = head[j..].iter().position(|b| *b == b')') else {
                return Head::Other;
            };
            j += end + 1;
            while head.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
                j += 1;
            }
        }
    }
    let name = j;
    if head.get(name..name + 2) == Some(b"r#") {
        j += 2;
    }
    if matches!(head.get(name), Some(b'[' | b'&' | b'*' | b'!' | b'(')) {
        return Head::Field;
    }
    if head.get(name).is_none_or(u8::is_ascii_digit) {
        return Head::Other;
    }
    while j < head.len() && (head[j].is_ascii_alphanumeric() || head[j] == b'_') {
        j += 1;
    }
    if j == name {
        return Head::Other;
    }
    let after = skip_ws(head, j);
    let word = &head[name..j];
    if word == b"fn" && head.get(after) == Some(&b'(') {
        return Head::Field;
    }
    if ITEM_KEYWORDS.contains(&word) {
        return Head::Item;
    }
    if head[after..].starts_with(b"::") {
        return Head::Other;
    }
    if matches!(
        head.get(after),
        Some(b':' | b',' | b'}' | b'<' | b')' | b'(' | b'=')
    ) {
        Head::Field
    } else {
        Head::Other
    }
}

/// If the head at `start` is a match arm (`pattern => body`), the index just
/// past the arm: past its `,`, or at the `}` closing the `match`.
fn arm_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut depth = 0i32;
    while j < b.len() {
        if let Some(end) = skip_literal(b, j) {
            j = end;
            continue;
        }
        match b[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 && b[j] == b'}' && !continues_pattern(b, skip_ws(b, j + 1)) {
                    return None;
                }
            }
            b';' | b',' if depth == 0 => return None,
            b'=' if depth == 0 && b.get(j + 1) == Some(&b'>') => {
                return Some(arm_body_end(b, j + 2));
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Whether the text at `i`, after a `{ .. }` in a pattern, still belongs to
/// that pattern: `=>`, an alternative `|` or an `if` guard.
fn continues_pattern(b: &[u8], i: usize) -> bool {
    let rest = &b[i.min(b.len())..];
    rest.starts_with(b"=>") || rest.starts_with(b"|") || starts_with_word(rest, b"if")
}

fn starts_with_word(rest: &[u8], word: &[u8]) -> bool {
    rest.starts_with(word)
        && !rest
            .get(word.len())
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Index just past a match arm's body starting at `start` (just after `=>`).
fn arm_body_end(b: &[u8], start: usize) -> usize {
    let mut j = skip_ws(b, start);
    if b.get(j) == Some(&b'{') {
        let end = skip_block(b, j);
        let next = skip_ws(b, end);
        return if b.get(next) == Some(&b',') {
            next + 1
        } else {
            end
        };
    }
    let mut depth = 0i32;
    while j < b.len() {
        if let Some(end) = skip_literal(b, j) {
            j = end;
            continue;
        }
        match b[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return j;
                }
                depth -= 1;
                if depth == 0 && b[j] == b'}' {
                    let next = skip_ws(b, j + 1);
                    let rest = &b[next.min(b.len())..];
                    if b.get(next) == Some(&b',') {
                        return next + 1;
                    }
                    if !(starts_with_word(rest, b"else")
                        || rest.starts_with(b".")
                        || rest.starts_with(b"?"))
                    {
                        return j + 1;
                    }
                }
            }
            b',' if depth == 0 => return j + 1,
            _ => {}
        }
        j += 1;
    }
    b.len()
}

/// Whether the `=` at `j` is an assignment or a discriminant, not part of
/// `==`, `=>`, `<=`, `>=` or `!=`.
fn is_assignment(b: &[u8], j: usize) -> bool {
    let next = b.get(j + 1);
    let previous = j.checked_sub(1).and_then(|p| b.get(p));
    !matches!(next, Some(b'=' | b'>')) && !matches!(previous, Some(b'=' | b'<' | b'>' | b'!'))
}

/// Index just past a field's `,` (at the `}` or `)` closing the enclosing
/// body when only whitespace and line comments follow), or at the unmatched
/// `}` or `)` that ends it. `<` and `>` are counted only in the field's type,
/// never after a discriminant's `=`.
fn field_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut brackets = 0i32;
    let mut angles = 0i32;
    let mut braces = 0i32;
    let mut expression = false;
    while j < b.len() {
        if let Some(end) = skip_literal(b, j) {
            j = end;
            continue;
        }
        let closed = brackets == 0 && braces == 0;
        match b[j] {
            b'-' if b.get(j + 1) == Some(&b'>') => j += 2,
            b'[' | b'(' => {
                brackets += 1;
                j += 1;
            }
            b']' => {
                brackets -= 1;
                j += 1;
            }
            b')' if closed => return Some(j),
            b')' => {
                brackets -= 1;
                j += 1;
            }
            b'=' if closed && is_assignment(b, j) => {
                expression = true;
                j += 1;
            }
            b'<' if !expression && b.get(j + 1) != Some(&b'=') => {
                angles += angle_openings(b, j);
                j += angle_openings(b, j) as usize;
            }
            b'>' if !expression && angles > 0 && b.get(j + 1) != Some(&b'=') => {
                angles -= 1;
                j += 1;
            }
            b'{' => {
                braces += 1;
                j += 1;
            }
            b';' if closed => return Some(j + 1),
            b',' if closed && angles == 0 => {
                let mut after = skip_ws(b, j + 1);
                while b[after..].starts_with(b"//") {
                    after = skip_ws(
                        b,
                        after + 2 + b[after..].iter().take_while(|b| **b != b'\n').count(),
                    );
                }
                if matches!(b.get(after), Some(b'}' | b')')) {
                    return Some(after);
                }
                return Some(j + 1);
            }
            b'}' if braces > 0 => {
                braces -= 1;
                j += 1;
            }
            b'}' if closed => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Number of opening `<` characters at `i` (nested generic paths use `<<`).
fn angle_openings(b: &[u8], i: usize) -> i32 {
    b[i..].iter().take_while(|c| **c == b'<').count() as i32
}

/// Index just past the item whose head starts at `j`: a `;`-terminated
/// declaration or a `{`-delimited body, scanning the head with the same lexer
/// so a `{`, `;` or `[` inside a string, a char literal, a comment or an array
/// type (`[u8; 4]`) cannot end it early. An unmatched `}`, `)` or `]` ends it
/// where it stands, so it never runs past its enclosing body.
fn item_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut brackets = 0i32;
    while j < b.len() {
        if let Some(end) = skip_literal(b, j) {
            j = end;
            continue;
        }
        match b[j] {
            b'[' | b'(' => brackets += 1,
            b']' | b')' | b'}' if brackets == 0 => return Some(j),
            b']' | b')' => brackets -= 1,
            b';' if brackets == 0 => return Some(j + 1),
            b'{' if brackets == 0 => return Some(skip_block(b, j)),
            _ => {}
        }
        j += 1;
    }
    None
}

/// Index just past the char literal starting at `i` (a lifetime `'a` is not
/// one and is left to the caller).
fn skip_char_literal(b: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    if b.get(j) == Some(&b'\\') {
        j += 2;
    } else if b.get(j).is_some_and(u8::is_ascii) {
        j += 1;
    }
    if b.get(j) == Some(&b'\'') {
        j + 1
    } else {
        i + 1
    }
}

/// Index just past the block comment starting at `i`.
fn skip_comment(b: &[u8], i: usize) -> usize {
    let (mut j, mut depth) = (i + 2, 1);
    while j < b.len() && depth > 0 {
        if b[j..].starts_with(b"/*") {
            depth += 1;
            j += 2;
        } else if b[j..].starts_with(b"*/") {
            depth -= 1;
            j += 2;
        } else {
            j += 1;
        }
    }
    j
}
