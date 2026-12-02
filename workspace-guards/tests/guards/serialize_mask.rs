//! Regression guard for the serializer "silent `& MASK` wrap" class (#1129).
//!
//! A serializer that packs a struct field into a bit-field with
//! `(self.field & MASK) << n` silently drops the high bits of an over-range
//! value (a 4-bit field given `0x13` is written as `3`), emitting a valid-
//! looking but different descriptor. The fix is
//! `broadcast_core::len::fit_mask(value, MASK, "field")?`, which returns
//! `Error::FieldOverflow` instead.
//!
//! This is the cheap lexical half of the guard (the behavioural half is each
//! crate's `serialize_field_width*` test): it fails CI if a single-field `& MASK`
//! reappears in a serialize-side function under `src/` outside a
//! `#[cfg(test)]` module. A tripwire is lexical, not a proof; code review is
//! the real control.
//!
//! What counts as a hit: a ` & ` whose right operand is a mask (a hex literal
//! other than the byte-extraction `0xFF`, or an ALL_CAPS constant) and whose
//! left operand is a struct field / enum value (`self.x`, `e.x`, `x.to_u8()`),
//! in a function that is not on the parse/accessor side, and which is not a
//! pure boolean flag test (`(x & MASK) != 0`). Splitting an already
//! range-checked *local* across two bytes (`(lt & 0x0F) << 4`,
//! `(v >> 8) as u8 & 0x0F`) is not a hit: the whole field is checked up front
//! and the mask is only a bit-split.

use workspace_guards::src_files;

pub struct Crate {
    pub name: &'static str,
    /// Fewest `src/` files the scan must see (catches a wrong path).
    pub min_files: usize,
    /// `(file suffix, line substring, reason)`: each exemption is pinned to
    /// the exact source text so a moved/changed line re-opens the question.
    pub allow: &'static [(&'static str, &'static str, &'static str)],
}

/// Function-name prefixes that are on the parse / accessor side: a mask there
/// extracts bits from received bytes and cannot overflow a field.
const READ_SIDE: &[&str] = &[
    "parse",
    "read",
    "decode",
    "from",
    "try_from",
    "is_",
    "has_",
    "name",
    "to_",
    "flags",
    "next",
    "iter",
    "get",
    "find",
    "check",
    "lookup",
    "contains",
    "matches",
    "section",
    "header",
    "pil_",
    "receiver_",
    "subcell_",
    "cell_",
    "version",
    "consider",
    "bits",
    "sext",
    "bit_rate",
];

fn is_mask_token(tok: &str) -> bool {
    if let Some(hex) = tok.strip_prefix("0x") {
        let digits: String = hex.chars().filter(|c| *c != '_').collect();
        return !digits.is_empty() && !digits.eq_ignore_ascii_case("ff");
    }
    // Binary literals (`& 0b111`) and plain decimal literals (`& 1`, `& 15`)
    // are masks too: the five serializers #1197 claimed to convert (nordig
    // `& 1`, cp `& 0b111`, supplementary_audio `& 1`, s2x/s2xv2 `& 1`) all
    // used them and slipped past a hex/ALL_CAPS-only matcher.
    if let Some(bin) = tok.strip_prefix("0b") {
        let digits: String = bin.chars().filter(|c| *c != '_').collect();
        return !digits.is_empty() && digits.chars().all(|c| c == '0' || c == '1');
    }
    if tok.chars().all(|c| c.is_ascii_digit() || c == '_')
        && tok.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        let digits: String = tok.chars().filter(|c| *c != '_').collect();
        // 0 and 255 are not masks of a packed field (255 = byte extraction).
        return digits != "0" && digits != "255";
    }
    tok.len() > 2
        && tok
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && tok.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Is the operand immediately left of the `&` a struct field / enum value
/// (as opposed to a range-checked local being bit-split)?
fn lhs_is_field(lhs: &str) -> bool {
    // Take the operand: back to the previous top-level `(`, `|`, `=`, `,`.
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in lhs.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    start = i + 1;
                    break;
                }
                depth -= 1;
            }
            '|' | '=' | ',' if depth == 0 => {
                start = i + 1;
                break;
            }
            _ => {}
        }
    }
    let operand = lhs[start..].trim();
    if operand.contains(">>") || operand.contains("<<") {
        return false;
    }
    // A bare `reserved*` identifier is a reserved-bit value passed into a
    // helper (s2x `pack_*(.., reserved_zero_future_use_1, ..)`): the caller's
    // value is just as unchecked as `self.reserved*`.
    // Same for a bare `version_number` parameter of a shared header helper
    // (`b5_of`): the review of the tables batch found `b1_of`/`b5_of`/
    // `write_pid_r` masking inside `tables/mod.rs` helpers, invisible here
    // because the helper exempted itself by name (`b1*`) and took the field as a
    // bare parameter rather than `self.field`.
    operand.starts_with("reserved")
        || operand == "version_number"
        || operand.contains("self.")
        || operand.contains(".to_u8()")
        || operand.contains(".to_u16()")
        || operand.contains(".unwrap_or(")
        || operand.contains(".ok_or(")
        || (operand.contains('.') && !operand.contains(".len()"))
}

/// `(self.field << N)` / `(e.field.to_u8() << N)`: a bare struct field or enum
/// code shifted into a packed byte with no range check (a `u8` shift silently
/// drops the high bits).
fn shifts_bare_field(ctx: &str) -> bool {
    let b = ctx.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'<' && b[i + 1] == b'<' && (i == 0 || b[i - 1] != b'<') {
            let lhs = ctx[..i].trim_end();
            let start = lhs
                .rfind(|c: char| {
                    !(c.is_alphanumeric() || c == '_' || c == '.' || c == '(' || c == ')')
                })
                .map_or(0, |p| p + 1);
            let operand = lhs[start..].trim_start_matches('(');
            let operand = operand.strip_suffix(".to_u8()").unwrap_or(operand);
            if operand.starts_with("self.")
                && operand[5..]
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// A public getter, `pub fn x(&self) -> T`: the only input is the stored
/// field and it returns a bare value, so a mask there extracts bits and cannot
/// overflow a field. A serializing helper returns `Result` or takes a buffer.
fn is_public_getter(line: &str) -> bool {
    line.starts_with("pub ")
        && (line.contains("(&self)") || line.contains("(self)"))
        && line.contains("->")
        && !line.contains("Result")
}

fn hits_in(body: &str) -> Vec<(usize, String)> {
    let prod = workspace_guards::scan::non_test_source_blanked(body);
    let mut cur_fn = String::new();
    let mut in_getter = false;
    let mut out = Vec::new();
    // Join each statement across lines so a multi-line `x\n & MASK` is seen.
    let lines: Vec<&str> = prod.lines().collect();
    for (n, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if let Some(rest) = line.split("fn ").nth(1).filter(|_| {
            line.starts_with("fn ")
                || line.starts_with("pub fn ")
                || line.starts_with("pub(crate) fn ")
                || line.starts_with("pub const fn ")
                || line.starts_with("const fn ")
        }) {
            cur_fn = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            in_getter = is_public_getter(line);
        }
        if line.starts_with("//") || line.contains("fit_mask") {
            continue;
        }
        if in_getter || READ_SIDE.iter().any(|p| cur_fn.starts_with(p)) {
            continue;
        }
        // Look at the line plus the previous one (rustfmt breaks `x\n & M`).
        let mut ctx = String::new();
        if n > 0 && line.starts_with('&') {
            ctx.push_str(lines[n - 1].trim());
            ctx.push(' ');
        }
        ctx.push_str(line);
        let bytes: Vec<char> = ctx.chars().collect();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == '&'
                && bytes.get(i + 1) != Some(&'&')
                && (i == 0 || bytes[i - 1] != '&')
                && (i == 0 || bytes[i - 1] != '(')
                && bytes.get(i + 1) == Some(&' ')
            {
                // A path-qualified constant (`& super::RESERVED_2`) is a mask
                // too: judge the last path segment, advance by the whole path.
                let rhs_path: String = bytes[i + 2..]
                    .iter()
                    .take_while(|c| c.is_alphanumeric() || **c == '_' || **c == ':')
                    .collect();
                let rhs = rhs_path.rsplit("::").next().unwrap_or("").to_string();
                let after: String = bytes[i + 2 + rhs_path.len()..].iter().collect();
                let lhs: String = bytes[..i].iter().collect();
                let is_flag_test = {
                    let a = after.trim_start_matches(')').trim_start();
                    a.starts_with("!= 0") || a.starts_with("== 0") || a.starts_with("!=")
                };
                if is_mask_token(&rhs) && !is_flag_test && lhs_is_field(&lhs) {
                    out.push((n + 1, line.to_string()));
                    break;
                }
            }
            i += 1;
        }
        if shifts_bare_field(&ctx) && !out.iter().any(|(l, _)| *l == n + 1) {
            out.push((n + 1, line.to_string()));
        }
    }
    out
}

fn problems_in(c: &Crate, files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (path, body) in files {
        for (n, line) in hits_in(body) {
            if c.allow
                .iter()
                .any(|(f, sub, _)| path.ends_with(f) && line.contains(sub))
            {
                continue;
            }
            problems.push(format!("{}: {path}:{n}: {line}", c.name));
        }
    }
    problems
}

#[test]
fn no_unchecked_field_mask_in_serializers() {
    let mut problems = Vec::new();
    for c in crate::serialize_mask_data::TABLE {
        let files = src_files(c.name);
        assert!(
            files.len() >= c.min_files,
            "{}: scan found too few files under src",
            c.name
        );
        problems.extend(problems_in(c, &files));
    }
    assert!(
        problems.is_empty(),
        "single-field `& MASK` in a serializer silently wraps an over-range \
         value; use broadcast_core::len::fit_mask(value, MASK, \"field\")? \
         (or allow-list with a reason):\n{}",
        problems.join("\n")
    );
}

#[test]
fn table_covers_every_workspace_member() {
    let names: Vec<&str> = crate::serialize_mask_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    let exempt: Vec<&str> = crate::serialize_mask_data::EXEMPT
        .iter()
        .map(|(name, _)| *name)
        .collect();
    crate::common::assert_table_covers_members("serialize_mask", &names, &exempt);
}

#[test]
fn exempt_entries_are_reasoned() {
    for (name, reason) in crate::serialize_mask_data::EXEMPT {
        assert!(
            !reason.trim().is_empty(),
            "{name}: exemption needs a reason"
        );
    }
}

#[test]
fn allow_entries_are_reasoned_and_still_match_a_site() {
    let mut problems = Vec::new();
    for c in crate::serialize_mask_data::TABLE {
        let files = src_files(c.name);
        for (file, line, reason) in c.allow {
            assert!(
                !reason.trim().is_empty() && !line.trim().is_empty() && !file.is_empty(),
                "{}: allow entry ({file}) needs an exact line pin and a reason",
                c.name
            );
            let matched = files.iter().any(|(path, body)| {
                path.ends_with(file) && hits_in(body).iter().any(|(_, l)| l.contains(line))
            });
            if !matched {
                problems.push(format!("{}: {file}: {line}", c.name));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "allow entries that match no flagged site (stale; delete them):\n{}",
        problems.join("\n")
    );
}

/// The scanner must bite: a synthetic serializer containing the bad pattern
/// is flagged, the checked form and a parse-side extraction are not.
#[test]
fn scanner_bites_on_the_bad_pattern() {
    let bad = "fn serialize_into(&self) {\n    let b = (self.reserved & RESERVED_MASK) << 4;\n}\n";
    assert_eq!(hits_in(bad).len(), 1, "bad pattern must be flagged");
    let bad_to_u8 = "fn serialize_into(&self) {\n    let b = self.kind.to_u8() & 0x0F;\n}\n";
    assert_eq!(hits_in(bad_to_u8).len(), 1);
    let ok = "fn serialize_into(&self) {\n    let b = fit_mask(self.reserved, RESERVED_MASK, \"reserved\")? << 4;\n}\n";
    assert!(hits_in(ok).is_empty());
    let parse = "fn parse(b: &[u8]) {\n    let r = (self.x & RESERVED_MASK) >> 4;\n}\n";
    assert!(hits_in(parse).is_empty());
    // The #1197 miss: binary / decimal masks (`& 1`, `& 0b111`).
    let dec = "fn serialize_into(&self) {\n    let b = (entry.reserved & 1) << 6;\n}\n";
    assert_eq!(hits_in(dec).len(), 1, "decimal mask must be flagged");
    let bin = "fn serialize_into(&self) {\n    let b = u16::from(self.rfu & 0b111) << 13;\n}\n";
    assert_eq!(hits_in(bin).len(), 1, "binary mask must be flagged");
    let split = "fn serialize_into(&self) {\n    let b = (lt & 0x0F) << 4;\n}\n";
    assert!(hits_in(split).is_empty());
    let bare_shift = "fn serialize_into(&self) {\n    buf[0] = (self.version << 4) | 1;\n}\n";
    assert_eq!(
        hits_in(bare_shift).len(),
        1,
        "bare field shift must be flagged"
    );
    let checked_shift = "fn serialize_into(&self) {\n    buf[0] = (fit_mask(self.version, 0x0F, \"v\")? << 4) | 1;\n}\n";
    assert!(hits_in(checked_shift).is_empty());
}

/// The helper-level gap found in review: a mask inside a shared header helper
/// that receives the field as a bare parameter (`b1_of`, `b5_of`,
/// `write_pid_r`, `write_desc_loop_len_r`) must be flagged, and the checked
/// forms must not be.
#[test]
fn scanner_bites_on_header_helper_bodies() {
    let b1 = "pub(crate) fn b1_of(ssi: bool, reserved_b1: u8) -> u8 {\n    ((reserved_b1 & RESERVED_2) << 4)\n}\n";
    assert_eq!(hits_in(b1).len(), 1, "b1_of-style mask must be flagged");
    let b5 = "pub(crate) fn b5_of(reserved_b5: u8, version_number: u8) -> u8 {\n    ((version_number & B5_VERSION_MASK) << 1)\n}\n";
    assert_eq!(
        hits_in(b5).len(),
        1,
        "bare version_number mask must be flagged"
    );
    let pid = "pub(crate) fn write_pid_r(buf: &mut [u8], reserved: u8) {\n    buf[0] = ((reserved & RESERVED_3) << 5);\n}\n";
    assert_eq!(
        hits_in(pid).len(),
        1,
        "write_pid_r-style mask must be flagged"
    );
    let reserved_field = "fn serialize_into(&self) {\n    buf[5] = ((self.reserved_b5 & super::RESERVED_2) << 6);\n}\n";
    assert_eq!(hits_in(reserved_field).len(), 1);
    let checked = "pub(crate) fn b5_of(reserved_b5: u8, version_number: u8) -> Result<u8> {\n    Ok((fit_mask(reserved_b5, RESERVED_2, \"r\")? << 6) | (fit_mask(version_number, B5_VERSION_MASK, \"v\")? << 1))\n}\n";
    assert!(hits_in(checked).is_empty());
}

#[test]
fn a_public_getter_is_read_side_but_a_private_packer_is_not() {
    let getter = "pub const fn reserved(&self) -> u8 {\n    self.flags & RESERVED_MASK\n}\n";
    assert!(hits_in(getter).is_empty());
    let packer = "fn encode_word(&self) -> u32 {\n    u32::from(self.a) & A_MASK\n}\n";
    assert_eq!(hits_in(packer).len(), 1);
    let pub_serializer = "pub fn pack(&self) -> Result<u16> {\n    Ok(self.a & A_MASK)\n}\n";
    assert_eq!(hits_in(pub_serializer).len(), 1);
}

#[test]
fn a_test_module_in_the_middle_does_not_hide_the_code_after_it() {
    let body = "#[cfg(test)]\nmod t {\n    fn f() {}\n}\nfn g(s: &S) {\n    buf[0] = (s.v & 0x0F) << 4;\n}\n";
    assert_eq!(hits_in(body).len(), 1, "{:?}", hits_in(body));
}
