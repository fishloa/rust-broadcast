//! The byte ranges of a parsed source file that an attribute predicate gates
//! out: every item, field, variant, match arm, statement, expression,
//! parameter and pattern carrying an attribute the predicate accepts, found
//! with `syn` so no literal, comment or operator can misplace a boundary.
//! The bodies of macro invocations that parse as items, statements or
//! comma-separated expressions are searched too; a body that parses as none
//! of them (a `macro_rules!` transcriber) is left to the lexer.

use std::ops::Range;

use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Arm, AttrStyle, Attribute, Block, Expr, Field, FieldPat, FieldValue, File, FnArg,
    FnPtrVariadic, ForeignItem, GenericParam, ImplItem, Item, Macro, NamedArg, Pat, Stmt, Token,
    TraitItem, Variadic, Variant,
};

const BYTE_ORDER_MARK: char = '\u{feff}';
const SHEBANG: &str = "#!";
const INNER_ATTRIBUTE: &str = "#![";

/// A range of the source to blank, or, for a macro body `syn` cannot parse, to
/// filter with the lexer.
pub(super) struct Removal {
    pub(super) range: Range<usize>,
    pub(super) lexed: bool,
}

/// What to remove from `src`, in source order, or why `src` did not parse.
pub(super) fn removals(src: &str, matches: &impl Fn(&str) -> bool) -> Result<Vec<Removal>, String> {
    let result = find(src, matches);
    proc_macro2::extra::invalidate_current_thread_spans();
    result
}

fn find(src: &str, matches: &impl Fn(&str) -> bool) -> Result<Vec<Removal>, String> {
    let file: File = syn::parse_str(&parseable(src)).map_err(|e| {
        let at = e.span().start();
        format!("line {}:{}: {e}", at.line, at.column)
    })?;
    let mut finder = Finder {
        src,
        matches,
        removals: Vec::new(),
    };
    if finder.gated(&file.attrs) {
        return Ok(vec![Removal {
            range: 0..src.len(),
            lexed: false,
        }]);
    }
    finder.visit_file(&file);
    finder.removals.sort_by_key(|r| r.range.start);
    Ok(finder.removals)
}

/// `src` with a leading byte order mark and shebang line replaced by spaces of
/// the same byte length, so every offset `syn` reports is an offset in `src`.
fn parseable(src: &str) -> String {
    let mut text = String::with_capacity(src.len());
    let mut rest = src;
    if let Some(after) = rest.strip_prefix(BYTE_ORDER_MARK) {
        text.extend(std::iter::repeat_n(' ', BYTE_ORDER_MARK.len_utf8()));
        rest = after;
    }
    if rest.starts_with(SHEBANG) && !rest.starts_with(INNER_ATTRIBUTE) {
        let end = rest.find('\n').unwrap_or(rest.len());
        text.extend(std::iter::repeat_n(' ', end));
        rest = &rest[end..];
    }
    text.push_str(rest);
    text
}

struct Finder<'a, M> {
    src: &'a str,
    matches: &'a M,
    removals: Vec<Removal>,
}

impl<M: Fn(&str) -> bool> Finder<'_, M> {
    fn gated(&self, attrs: &[Attribute]) -> bool {
        attrs.iter().any(|attr| {
            !attr.path().is_ident("doc")
                && self
                    .src
                    .get(attr.span().byte_range())
                    .is_some_and(|text| (self.matches)(text))
        })
    }

    /// Records `node` when `attrs` gates it, from its first attribute that is
    /// not a doc comment through a `,` that directly follows it.
    fn take(&mut self, attrs: &[Attribute], node: &impl Spanned) -> bool {
        if !self.gated(attrs) {
            return false;
        }
        let mut range = node.span().byte_range();
        for attr in attrs
            .iter()
            .take_while(|a| matches!(a.style, AttrStyle::Outer) && a.path().is_ident("doc"))
        {
            range.start = attr.span().byte_range().end;
        }
        let rest = &self.src[range.end.min(self.src.len())..];
        let gap = rest.len() - rest.trim_start().len();
        if rest[gap..].starts_with(',') {
            range.end += gap + ','.len_utf8();
        }
        self.removals.push(Removal {
            range,
            lexed: false,
        });
        true
    }

    fn visit_macro_body(&mut self, mac: &Macro) {
        let tokens = &mac.tokens;
        if let Ok(items) = parse_items.parse2(tokens.clone()) {
            items.iter().for_each(|item| self.visit_item(item));
        } else if let Ok(stmts) = Block::parse_within.parse2(tokens.clone()) {
            stmts.iter().for_each(|stmt| self.visit_stmt(stmt));
        } else if let Ok(exprs) =
            Punctuated::<Expr, Token![,]>::parse_terminated.parse2(tokens.clone())
        {
            exprs.iter().for_each(|expr| self.visit_expr(expr));
        } else {
            let delimiter = mac.delimiter.span();
            let range = delimiter.open().byte_range().end..delimiter.close().byte_range().start;
            if self
                .src
                .get(range.clone())
                .is_some_and(|body| body.contains("#["))
            {
                self.removals.push(Removal { range, lexed: true });
            }
        }
    }
}

fn parse_items(input: ParseStream) -> syn::Result<Vec<Item>> {
    let mut items = Vec::new();
    while !input.is_empty() {
        items.push(input.parse()?);
    }
    Ok(items)
}

macro_rules! attrs_of {
    ($node:expr, $kind:ident: $($variant:ident),* $(,)?) => {
        match $node {
            $($kind::$variant(inner) => inner.attrs.as_slice(),)*
            _ => &[],
        }
    };
}

fn item_attrs(item: &Item) -> &[Attribute] {
    attrs_of!(item, Item: Const, Enum, ExternCrate, Fn, ForeignMod, Impl, Macro, Mod, Static,
        Struct, Trait, TraitAlias, Type, Union, Use)
}

fn expr_attrs(expr: &Expr) -> &[Attribute] {
    attrs_of!(expr, Expr: Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure,
        Const, Continue, Field, ForLoop, Group, If, Index, Infer, Let, Lit, Loop, Macro, Match,
        MethodCall, Paren, Path, Range, RawAddr, Reference, Repeat, Return, Struct, Try, TryBlock,
        Tuple, Unary, Unsafe, While, Yield)
}

fn pat_attrs(pat: &Pat) -> &[Attribute] {
    attrs_of!(pat, Pat: Const, Guard, Ident, Lit, Macro, Or, Paren, Path, Range, Reference, Rest,
        Slice, Struct, Tuple, TupleStruct, Type, Wild)
}

fn stmt_attrs(stmt: &Stmt) -> &[Attribute] {
    match stmt {
        Stmt::Local(local) => &local.attrs,
        Stmt::Item(item) => item_attrs(item),
        Stmt::Expr(expr, _) => expr_attrs(expr),
        Stmt::Macro(mac) => &mac.attrs,
    }
}

/// `syn` attaches an expression-statement attribute to the leftmost operand,
/// so the gated attributes can sit several expression layers below the
/// statement. Returns the gated ones found down that left edge.
fn gated_stmt_attrs<'a>(
    src: &str,
    matches: &impl Fn(&str) -> bool,
    stmt: &'a Stmt,
) -> &'a [Attribute] {
    let gated = |attrs: &[Attribute]| {
        attrs.iter().any(|attr| {
            !attr.path().is_ident("doc")
                && src
                    .get(attr.span().byte_range())
                    .is_some_and(|text| matches(text))
        })
    };
    let mut expr = match stmt {
        Stmt::Expr(expr, _) => expr,
        _ => return &[],
    };
    loop {
        let attrs = expr_attrs(expr);
        if gated(attrs) {
            return attrs;
        }
        expr = match expr {
            Expr::Assign(node) => &node.left,
            Expr::Binary(node) => &node.left,
            Expr::Cast(node) => &node.expr,
            Expr::Unary(node) => &node.expr,
            Expr::Index(node) => &node.expr,
            Expr::Field(node) => &node.base,
            Expr::MethodCall(node) => &node.receiver,
            Expr::Try(node) => &node.expr,
            Expr::Group(node) => &node.expr,
            Expr::Paren(node) => &node.expr,
            _ => return &[],
        };
    }
}

impl<'ast, M: Fn(&str) -> bool> Visit<'ast> for Finder<'_, M> {
    fn visit_item(&mut self, node: &'ast Item) {
        if !self.take(item_attrs(node), node) {
            visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast ImplItem) {
        let attrs = attrs_of!(node, ImplItem: Const, Fn, Type, Macro);
        if !self.take(attrs, node) {
            visit::visit_impl_item(self, node);
        }
    }

    fn visit_trait_item(&mut self, node: &'ast TraitItem) {
        let attrs = attrs_of!(node, TraitItem: Const, Fn, Type, Macro);
        if !self.take(attrs, node) {
            visit::visit_trait_item(self, node);
        }
    }

    fn visit_foreign_item(&mut self, node: &'ast ForeignItem) {
        let attrs = attrs_of!(node, ForeignItem: Fn, Static, Type, Macro);
        if !self.take(attrs, node) {
            visit::visit_foreign_item(self, node);
        }
    }

    fn visit_field(&mut self, node: &'ast Field) {
        if !self.take(&node.attrs, node) {
            visit::visit_field(self, node);
        }
    }

    fn visit_variant(&mut self, node: &'ast Variant) {
        if !self.take(&node.attrs, node) {
            visit::visit_variant(self, node);
        }
    }

    fn visit_arm(&mut self, node: &'ast Arm) {
        if !self.take(&node.attrs, node) {
            visit::visit_arm(self, node);
        }
    }

    fn visit_stmt(&mut self, node: &'ast Stmt) {
        if !self.take(gated_stmt_attrs(self.src, self.matches, node), node)
            && !self.take(stmt_attrs(node), node)
        {
            visit::visit_stmt(self, node);
        }
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        if !self.take(expr_attrs(node), node) {
            visit::visit_expr(self, node);
        }
    }

    fn visit_field_value(&mut self, node: &'ast FieldValue) {
        if !self.take(&node.attrs, node) {
            visit::visit_field_value(self, node);
        }
    }

    fn visit_field_pat(&mut self, node: &'ast FieldPat) {
        if !self.take(&node.attrs, node) {
            visit::visit_field_pat(self, node);
        }
    }

    fn visit_pat(&mut self, node: &'ast Pat) {
        if !self.take(pat_attrs(node), node) {
            visit::visit_pat(self, node);
        }
    }

    fn visit_generic_param(&mut self, node: &'ast GenericParam) {
        let attrs = match node {
            GenericParam::Lifetime(param) => &param.attrs,
            GenericParam::Type(param) => &param.attrs,
            GenericParam::Const(param) => &param.attrs,
        };
        if !self.take(attrs, node) {
            visit::visit_generic_param(self, node);
        }
    }

    fn visit_fn_arg(&mut self, node: &'ast FnArg) {
        let attrs = match node {
            FnArg::Receiver(receiver) => &receiver.attrs,
            FnArg::Typed(typed) => &typed.attrs,
        };
        if !self.take(attrs, node) {
            visit::visit_fn_arg(self, node);
        }
    }

    fn visit_named_arg(&mut self, node: &'ast NamedArg) {
        if !self.take(&node.attrs, node) {
            visit::visit_named_arg(self, node);
        }
    }

    fn visit_fn_ptr_variadic(&mut self, node: &'ast FnPtrVariadic) {
        if !self.take(&node.attrs, node) {
            visit::visit_fn_ptr_variadic(self, node);
        }
    }

    fn visit_variadic(&mut self, node: &'ast Variadic) {
        if !self.take(&node.attrs, node) {
            visit::visit_variadic(self, node);
        }
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        visit::visit_macro(self, node);
        self.visit_macro_body(node);
    }
}
