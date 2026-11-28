//! Repository map and symbol-reference lookup for the `repo_map` and
//! `find_references` tools.
//!
//! Both functions walk the files under a validated target directory with
//! [`ignore::WalkBuilder`] (honoring `.gitignore`, skipping hidden entries
//! such as `.git/`), sorted deterministically by path relative to the root.
//! Rust files are analyzed with `syn`: exact 1-based definition line spans,
//! doc-comment line spans, and whole-identifier matches that ignore comments
//! and string literals. Other languages route through
//! [`map_non_rust_file`] / [`find_non_rust_references`].

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

/// Build a compact structural map of the files under `subdir` (which must be
/// inside `root`): one `== <relpath> ==` header per file with entries, then
/// one line per item — `{summary} L<start>-L<end>[ [doc L<a>-L<b>]]` — with
/// exact 1-based line spans. `max_entries` caps the total number of entry
/// lines (headers are free); when the cap is hit, a truncation note is
/// appended and the walk stops. When `include_tests` is false, test code is
/// skipped: standalone test files/directories (`tests/`, `tests.rs`,
/// `*_test.rs`, `*_tests.rs`) and `#[cfg(test)]` items.
pub fn build_repo_map(
    root: &Path,
    subdir: &Path,
    max_entries: usize,
    include_tests: bool,
) -> Result<String, String> {
    let (root, subdir) = validate_paths(root, subdir)?;
    let files = walk_files(&root, &subdir)?;
    let mut out = String::new();
    let mut used = 0usize;
    for path in &files {
        if !include_tests && is_test_path(rel_of(&root, path)) {
            continue;
        }
        let Some(text) = read_text(path) else {
            continue;
        };
        let block = match path.extension().and_then(|e| e.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("rs") => map_rust_file(&text, include_tests),
            _ => map_non_rust_file(path, &text),
        };
        let Some(mut lines) = block else {
            continue;
        };
        if used >= max_entries {
            out.push_str(&format!("… (truncated at {max_entries} entries)\n"));
            break;
        }
        let budget = max_entries - used;
        let truncated = lines.len() > budget;
        if truncated {
            lines.truncate(budget);
        }
        out.push_str(&format!("== {} ==\n", rel_of(&root, path).display()));
        for line in &lines {
            out.push_str(line);
            out.push('\n');
        }
        used += lines.len();
        if truncated {
            out.push_str(&format!("… (truncated at {max_entries} entries)\n"));
            break;
        }
    }
    if out.is_empty() {
        Ok("(no entries)".to_string())
    } else {
        Ok(out)
    }
}

/// Find references to `symbol` in the files under `subdir` (which must be
/// inside `root`), emitting one line per hit —
/// `<relpath>:<line> [<kind>]: <trimmed source line>` — classified as
/// `[def]`, `[call]`, `[type]`, `[use]`, or `[ref]`. `max_matches` caps the
/// total number of matches. Empty symbols are rejected.
pub fn find_symbol_references(
    root: &Path,
    subdir: &Path,
    symbol: &str,
    max_matches: usize,
) -> Result<String, String> {
    if symbol.trim().is_empty() {
        return Err("symbol is empty".to_string());
    }
    let (root, subdir) = validate_paths(root, subdir)?;
    let files = walk_files(&root, &subdir)?;
    let mut out = String::new();
    let mut count = 0usize;
    for path in &files {
        let Some(text) = read_text(path) else {
            continue;
        };
        let found = match path.extension().and_then(|e| e.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("rs") => find_rust_references(&text, symbol),
            _ => find_non_rust_references(path, &text, symbol),
        };
        let Some(matches) = found else {
            continue;
        };
        let rel = rel_of(&root, path).to_string_lossy().into_owned();
        for (line, kind) in matches {
            if count >= max_matches {
                out.push_str(&format!("… (truncated at {max_matches} matches)\n"));
                return Ok(out);
            }
            let src = text.lines().nth(line - 1).unwrap_or_default().trim();
            out.push_str(&format!("{rel}:{line} [{kind}]: {src}\n"));
            count += 1;
        }
    }
    if out.is_empty() {
        Ok(format!("No matches for '{symbol}'."))
    } else {
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Walking
// ---------------------------------------------------------------------------

/// Canonicalize `root`/`subdir`, requiring `subdir` to be an existing
/// directory inside `root`.
fn validate_paths(root: &Path, subdir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", root.display()))?;
    let subdir = subdir
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", subdir.display()))?;
    if !subdir.is_dir() {
        return Err(format!("not a directory: {}", subdir.display()));
    }
    if !subdir.starts_with(&root) {
        return Err(format!(
            "subdir {} is outside root {}",
            subdir.display(),
            root.display()
        ));
    }
    Ok((root, subdir))
}

/// Recursively collect regular files under `subdir`, honoring `.gitignore`
/// and skipping hidden entries (`.git/` and friends), sorted by path
/// relative to `root`.
fn walk_files(root: &Path, subdir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in WalkBuilder::new(subdir).require_git(false).build() {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_some_and(|ft| ft.is_file()) {
            files.push(entry.path().to_path_buf());
        }
    }
    files.sort_by(|a, b| rel_of(root, a).cmp(rel_of(root, b)));
    Ok(files)
}

/// `path` relative to `root` (falling back to `path` itself).
fn rel_of<'a>(root: &'a Path, path: &'a Path) -> &'a Path {
    path.strip_prefix(root).unwrap_or(path)
}

/// Whether `rel` (relative to the root) is a standalone test file or lives
/// under a `tests/` directory: `tests/…`, `tests.rs`, `*_test.rs`,
/// `*_tests.rs`.
fn is_test_path(rel: &Path) -> bool {
    let in_tests_dir = rel
        .parent()
        .is_some_and(|p| p.components().any(|c| c.as_os_str() == "tests"));
    let name = rel.file_name().and_then(|f| f.to_str()).unwrap_or("");
    in_tests_dir || name == "tests.rs" || name.ends_with("_test.rs") || name.ends_with("_tests.rs")
}

/// Read a file as text, rejecting missing files and binaries (NUL bytes).
fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

// ---------------------------------------------------------------------------
// Rust mapping (syn)
// ---------------------------------------------------------------------------

/// Extract the entry lines for one Rust file: top-level items plus members
/// of `impl`/`trait` blocks and inline `mod` blocks. When `include_tests`
/// is false, `#[cfg(test)]` items are skipped. `None` when the file does
/// not parse or has no mappable items.
fn map_rust_file(text: &str, include_tests: bool) -> Option<Vec<String>> {
    let file = syn::parse_file(text).ok()?;
    let starts = line_starts(text);
    let mut lines = Vec::new();
    for item in &file.items {
        push_item(item, text, &starts, 0, include_tests, &mut lines);
    }
    (!lines.is_empty()).then_some(lines)
}

/// Append the entry line for one item (and, for `impl`/`trait` blocks and
/// inline `mod` blocks, the lines of their members, indented) to `out`.
/// `#[cfg(test)]` items are skipped unless `include_tests` is set.
fn push_item(
    item: &syn::Item,
    text: &str,
    starts: &[usize],
    indent: usize,
    include_tests: bool,
    out: &mut Vec<String>,
) {
    if !include_tests && is_cfg_test(item_attrs(item)) {
        return;
    }
    let entry = match item_entry(item, text, starts) {
        Some(e) => e,
        None => return,
    };
    out.push(format!("{}{}", "  ".repeat(indent), entry));
    match item {
        syn::Item::Impl(m) => {
            for member in &m.items {
                push_impl_member(member, text, starts, indent + 1, out);
            }
        }
        syn::Item::Trait(t) => {
            for member in &t.items {
                push_trait_member(member, text, starts, indent + 1, out);
            }
        }
        syn::Item::Mod(m) => {
            if let Some((_, items)) = &m.content {
                for item in items {
                    push_item(item, text, starts, indent + 1, include_tests, out);
                }
            }
        }
        _ => {}
    }
}

/// The entry line (`{summary} L<start>-L<end>[ [doc L<a>-L<b>]]`) for one
/// top-level item, or `None` for item kinds the map does not cover.
fn item_entry(item: &syn::Item, text: &str, starts: &[usize]) -> Option<String> {
    let (summary, start, end) = match item {
        syn::Item::Mod(m) => {
            let end = m
                .content
                .as_ref()
                .map(|(brace, _)| brace.span.join())
                .or_else(|| m.semi.as_ref().map(|s| s.span()))?;
            (
                format!("{}mod {}", vis_text(&m.vis), m.ident),
                def_start(&m.vis, &[], m.mod_token.span()),
                end,
            )
        }
        syn::Item::Struct(s) => {
            let end = match &s.fields {
                syn::Fields::Named(f) => f.brace_token.span.join(),
                syn::Fields::Unnamed(f) => f.paren_token.span.join(),
                syn::Fields::Unit => s.ident.span(),
            };
            (
                format!("{}struct {}", vis_text(&s.vis), s.ident),
                def_start(&s.vis, &[], s.struct_token.span()),
                end,
            )
        }
        syn::Item::Enum(e) => (
            format!("{}enum {}", vis_text(&e.vis), e.ident),
            def_start(&e.vis, &[], e.enum_token.span()),
            e.brace_token.span.join(),
        ),
        syn::Item::Trait(t) => (
            format!("{}trait {}", vis_text(&t.vis), t.ident),
            def_start(
                &t.vis,
                &[t.unsafety.map(|u| u.span()), t.auto_token.map(|a| a.span())],
                t.trait_token.span(),
            ),
            t.brace_token.span.join(),
        ),
        syn::Item::Impl(m) => {
            let from = start_byte(starts, m.impl_token.span())?;
            let to = start_byte(starts, m.brace_token.span.open())?;
            (
                slice_range(text, from, to)?,
                def_start(
                    &syn::Visibility::Inherited,
                    &[
                        m.defaultness.map(|d| d.span()),
                        m.unsafety.map(|u| u.span()),
                    ],
                    m.impl_token.span(),
                ),
                m.brace_token.span.join(),
            )
        }
        syn::Item::Type(t) => (
            format!("{}type {}", vis_text(&t.vis), t.ident),
            def_start(&t.vis, &[], t.type_token.span()),
            t.semi_token.span(),
        ),
        syn::Item::Const(c) => {
            let start = def_start(&c.vis, &[], c.const_token.span());
            let from = start_byte(starts, start)?;
            let to = start_byte(starts, c.eq_token.span())?;
            (slice_range(text, from, to)?, start, c.semi_token.span())
        }
        syn::Item::Static(s) => {
            let start = def_start(&s.vis, &[], s.static_token.span());
            let from = start_byte(starts, start)?;
            let to = start_byte(starts, s.eq_token.span())?;
            (slice_range(text, from, to)?, start, s.semi_token.span())
        }
        syn::Item::Fn(f) => fn_entry(&f.vis, &f.sig, Some(&f.block), None, text, starts)?,
        _ => return None,
    };
    Some(entry_line(
        &summary,
        start,
        end,
        doc_span_range(item_attrs(item)),
    ))
}

/// The entry line for one member of an `impl` block (or `None` for kinds the
/// map does not cover).
fn push_impl_member(
    member: &syn::ImplItem,
    text: &str,
    starts: &[usize],
    indent: usize,
    out: &mut Vec<String>,
) {
    let entry = match impl_member_entry(member, text, starts) {
        Some(e) => e,
        None => return,
    };
    out.push(format!(
        "{}{}",
        "  ".repeat(indent),
        entry_line(
            &entry.0,
            entry.1,
            entry.2,
            doc_span_range(impl_member_attrs(member))
        )
    ));
}

/// The summary and span of one `impl` member (or `None` for kinds the map
/// does not cover).
fn impl_member_entry(
    member: &syn::ImplItem,
    text: &str,
    starts: &[usize],
) -> Option<(String, Span, Span)> {
    match member {
        syn::ImplItem::Fn(f) => fn_entry(&f.vis, &f.sig, Some(&f.block), None, text, starts),
        syn::ImplItem::Const(c) => {
            let start = def_start(&c.vis, &[], c.const_token.span());
            let from = start_byte(starts, start)?;
            let to = start_byte(starts, c.eq_token.span())?;
            Some((slice_range(text, from, to)?, start, c.semi_token.span()))
        }
        syn::ImplItem::Type(t) => Some((
            format!("{}type {}", vis_text(&t.vis), t.ident),
            def_start(&t.vis, &[], t.type_token.span()),
            t.semi_token.span(),
        )),
        _ => None,
    }
}

/// The entry line for one member of a `trait` block (or `None` for kinds the
/// map does not cover).
fn push_trait_member(
    member: &syn::TraitItem,
    text: &str,
    starts: &[usize],
    indent: usize,
    out: &mut Vec<String>,
) {
    let entry = match trait_member_entry(member, text, starts) {
        Some(e) => e,
        None => return,
    };
    out.push(format!(
        "{}{}",
        "  ".repeat(indent),
        entry_line(
            &entry.0,
            entry.1,
            entry.2,
            doc_span_range(trait_member_attrs(member))
        )
    ));
}

/// The summary and span of one `trait` member (or `None` for kinds the map
/// does not cover).
fn trait_member_entry(
    member: &syn::TraitItem,
    text: &str,
    starts: &[usize],
) -> Option<(String, Span, Span)> {
    match member {
        syn::TraitItem::Fn(f) => fn_entry(
            &syn::Visibility::Inherited,
            &f.sig,
            f.default.as_ref(),
            f.semi_token.as_ref().map(|s| s.span()),
            text,
            starts,
        ),
        syn::TraitItem::Const(c) => {
            let start = c.const_token.span();
            let from = start_byte(starts, start)?;
            let to = match &c.default {
                Some((eq, _)) => start_byte(starts, eq.span())?,
                None => start_byte(starts, c.semi_token.span())?,
            };
            Some((slice_range(text, from, to)?, start, c.semi_token.span()))
        }
        syn::TraitItem::Type(t) => Some((
            format!("type {}", t.ident),
            t.type_token.span(),
            t.semi_token.span(),
        )),
        _ => None,
    }
}

/// The summary and span of a function (top-level or member): the source text
/// from the first definition token to just before the body's opening brace
/// (or the terminating `;` for bodyless trait methods).
fn fn_entry(
    vis: &syn::Visibility,
    sig: &syn::Signature,
    block: Option<&syn::Block>,
    semi: Option<Span>,
    text: &str,
    starts: &[usize],
) -> Option<(String, Span, Span)> {
    let start = def_start(
        vis,
        &[
            sig.constness.map(|t| t.span()),
            sig.asyncness.map(|t| t.span()),
            sig.unsafety.map(|t| t.span()),
            sig.abi.as_ref().map(|a| a.extern_token.span()),
        ],
        sig.fn_token.span(),
    );
    let to = block
        .and_then(|b| start_byte(starts, b.brace_token.span.open()))
        .or_else(|| semi.and_then(|s| start_byte(starts, s)))?;
    let from = start_byte(starts, start)?;
    let summary = slice_range(text, from, to)?;
    let end = block
        .map(|b| b.brace_token.span.join())
        .or_else(|| semi.filter(|_| block.is_none()))?;
    Some((summary, start, end))
}

/// The full entry line: `{summary} L<start>-L<end>[ [doc L<a>-L<b>]]`.
fn entry_line(summary: &str, start: Span, end: Span, doc: Option<(usize, usize)>) -> String {
    let mut line = format!("{} L{}-L{}", summary, start.start().line, end.end().line);
    if let Some((a, b)) = doc {
        line.push_str(&format!(" [doc L{a}-L{b}]"));
    }
    line
}

/// The first token of an item definition (attributes excluded): the
/// visibility when present, else the first qualifier, else the keyword.
fn def_start(vis: &syn::Visibility, qualifiers: &[Option<Span>], keyword: Span) -> Span {
    let vis = match vis {
        syn::Visibility::Inherited => None,
        syn::Visibility::Public(p) => Some(p.span()),
        syn::Visibility::Restricted(r) => Some(r.pub_token.span()),
    };
    vis.or_else(|| qualifiers.iter().flatten().next().copied())
        .unwrap_or(keyword)
}

/// The visibility as written (`pub`, `pub(crate)`, `pub(in path)`), with a
/// trailing space, or empty for private items.
fn vis_text(vis: &syn::Visibility) -> String {
    match vis {
        syn::Visibility::Inherited => String::new(),
        syn::Visibility::Public(_) => "pub ".to_string(),
        syn::Visibility::Restricted(r) => {
            let path = path_text(&r.path);
            if r.in_token.is_some() {
                format!("pub(in {path}) ")
            } else {
                format!("pub({path}) ")
            }
        }
    }
}

/// A path as written (ignoring segment generics, which never occur in
/// visibility paths).
fn path_text(path: &syn::Path) -> String {
    let mut s = String::new();
    if path.leading_colon.is_some() {
        s.push_str("::");
    }
    for (i, seg) in path.segments.iter().enumerate() {
        if i > 0 {
            s.push_str("::");
        }
        s.push_str(&seg.ident.to_string());
    }
    s
}

/// The `(start_line, end_line)` range of the item's `#[doc = …]` attributes
/// (inner and outer), or `None` when it has none.
fn doc_span_range(attrs: &[syn::Attribute]) -> Option<(usize, usize)> {
    let mut lo = usize::MAX;
    let mut hi = 0usize;
    for a in attrs {
        if a.path().is_ident("doc") {
            lo = lo.min(a.span().start().line);
            hi = hi.max(a.span().end().line);
        }
    }
    (lo != usize::MAX).then_some((lo, hi))
}

/// The attributes of a top-level item.
fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Mod(m) => &m.attrs,
        syn::Item::Struct(s) => &s.attrs,
        syn::Item::Enum(e) => &e.attrs,
        syn::Item::Trait(t) => &t.attrs,
        syn::Item::Impl(m) => &m.attrs,
        syn::Item::Type(t) => &t.attrs,
        syn::Item::Const(c) => &c.attrs,
        syn::Item::Static(s) => &s.attrs,
        syn::Item::Fn(f) => &f.attrs,
        _ => &[],
    }
}

/// Whether the attributes mark the item as test-only (`#[cfg(test)]`; other
/// cfg expressions are left alone).
fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .meta
                .require_list()
                .is_ok_and(|list| list.tokens.to_string().trim() == "test")
    })
}

/// The attributes of an `impl` member.
fn impl_member_attrs(member: &syn::ImplItem) -> &[syn::Attribute] {
    match member {
        syn::ImplItem::Fn(f) => &f.attrs,
        syn::ImplItem::Const(c) => &c.attrs,
        syn::ImplItem::Type(t) => &t.attrs,
        _ => &[],
    }
}

/// The attributes of a `trait` member.
fn trait_member_attrs(member: &syn::TraitItem) -> &[syn::Attribute] {
    match member {
        syn::TraitItem::Fn(f) => &f.attrs,
        syn::TraitItem::Const(c) => &c.attrs,
        syn::TraitItem::Type(t) => &t.attrs,
        _ => &[],
    }
}

// ---------------------------------------------------------------------------
// Source slicing (span-locations)
// ---------------------------------------------------------------------------

/// The byte offset of the start of each line (`starts[line - 1]`).
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// The byte offset of a span's start position.
fn start_byte(starts: &[usize], span: Span) -> Option<usize> {
    let loc = span.start();
    starts.get(loc.line - 1).map(|base| base + loc.column)
}

/// `text[from..to]` trimmed, or `None` when the range is invalid.
fn slice_range(text: &str, from: usize, to: usize) -> Option<String> {
    if from >= to || to > text.len() {
        return None;
    }
    Some(text[from..to].trim().to_string())
}

// ---------------------------------------------------------------------------
// Non-Rust mapping & references (tree-sitter + structural fallback)
// ---------------------------------------------------------------------------

use tree_sitter::{Node, Parser};

/// The entry block for one non-Rust file (without its `== … ==` header).
/// `None` when the file has no mappable structure.
fn map_non_rust_file(path: &Path, text: &str) -> Option<Vec<String>> {
    match ext_of(path).as_deref() {
        Some("md") | Some("markdown") => map_md_file(text),
        Some("c") | Some("h") => map_c_file(text),
        Some("lua") => map_lua_file(text),
        _ => map_fallback_file(text),
    }
}

/// Parse one Lua file with tree-sitter (error-tolerant).
fn parse_lua(text: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_lua::language()).is_err() {
        return None;
    }
    parser.parse(text, None)
}

/// Entry lines for one Lua file: top-level function declarations only.
fn map_lua_file(text: &str) -> Option<Vec<String>> {
    let tree = parse_lua(text)?;
    let root = tree.root_node();
    let mut cursor = tree.walk();
    let children: Vec<Node> = root.children(&mut cursor).collect();
    let mut lines = Vec::new();
    for node in &children {
        if node.kind() != "function_declaration" {
            continue;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            continue;
        };
        let Ok(name) = name_node.utf8_text(text.as_bytes()) else {
            continue;
        };
        let name = name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        lines.push(format!(
            "fn {name} L{}-L{}",
            node.start_position().row + 1,
            node.end_position().row + 1
        ));
    }
    (!lines.is_empty()).then_some(lines)
}

/// Fallback entry lines for one text file: one per line starting with a
/// definition keyword (`def`, `class`, `module`, `function`) or a
/// `[section]` header — the leading keyword doubles as the kind.
fn map_fallback_file(text: &str) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if is_fallback_entry(trimmed) {
            lines.push(format!("{trimmed} L{}-L{}", idx + 1, idx + 1));
        }
    }
    (!lines.is_empty()).then_some(lines)
}

/// Whether a trimmed line looks like a definition in the structural fallback.
fn is_fallback_entry(trimmed: &str) -> bool {
    trimmed.starts_with('[')
        || trimmed.starts_with("def ")
        || trimmed.starts_with("class ")
        || trimmed.starts_with("module ")
        || trimmed.starts_with("function ")
}

/// Parse one C file with tree-sitter (error-tolerant).
fn parse_c(text: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_c::language()).is_err() {
        return None;
    }
    parser.parse(text, None)
}

/// Entry lines for one C file: top-level declarations only.
fn map_c_file(text: &str) -> Option<Vec<String>> {
    let tree = parse_c(text)?;
    let root = tree.root_node();
    let mut cursor = tree.walk();
    let children: Vec<Node> = root.children(&mut cursor).collect();
    let mut lines = Vec::new();
    for (i, node) in children.iter().enumerate() {
        let Some((kind, name)) = c_decl_info(*node, text) else {
            continue;
        };
        let start = node.start_position().row + 1;
        let mut end = node.end_position().row + 1;
        // A top-level struct/union/enum's terminating `;` is a separate node.
        if matches!(
            node.kind(),
            "struct_specifier" | "union_specifier" | "enum_specifier"
        ) && children.get(i + 1).is_some_and(|n| n.kind() == ";")
        {
            end = (children[i + 1].end_position().row + 1).max(end);
        }
        lines.push(format!("{kind} {name} L{start}-L{end}"));
    }
    (!lines.is_empty()).then_some(lines)
}

/// `(kind, name)` for one top-level C declaration, or `None` for nodes the
/// map does not cover (comments, preprocessor lines, stray `;`, …).
fn c_decl_info(node: Node, text: &str) -> Option<(&'static str, String)> {
    let (kind, name) = match node.kind() {
        "function_definition" => (
            "fn",
            first_identifier(node.child_by_field_name("declarator")?, text)?,
        ),
        "type_definition" => {
            let name = node
                .child_by_field_name("declarator")
                .map(|d| {
                    d.utf8_text(text.as_bytes())
                        .unwrap_or("")
                        .trim()
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    node.child_by_field_name("type")
                        .and_then(|t| t.child_by_field_name("name"))
                        .map(|n| {
                            n.utf8_text(text.as_bytes())
                                .unwrap_or("")
                                .trim()
                                .to_string()
                        })
                        .filter(|s| !s.is_empty())
                })?;
            ("typedef", name)
        }
        "struct_specifier" => ("struct", specifier_name(node, text)?),
        "union_specifier" => ("union", specifier_name(node, text)?),
        "enum_specifier" => ("enum", specifier_name(node, text)?),
        "declaration" => {
            let decl = node.child_by_field_name("declarator")?;
            let kind = if contains_kind(decl, "function_declarator") {
                "fn"
            } else {
                "var"
            };
            (kind, first_identifier(decl, text)?)
        }
        _ => return None,
    };
    (!name.is_empty()).then_some((kind, name))
}

/// The `name` field of a struct/union/enum specifier.
fn specifier_name(node: Node, text: &str) -> Option<String> {
    let name = node.child_by_field_name("name")?;
    let s = name.utf8_text(text.as_bytes()).ok()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The first `identifier` in a C declarator subtree (the declared name).
fn first_identifier(root: Node, text: &str) -> Option<String> {
    if root.kind() == "identifier" {
        return root.utf8_text(text.as_bytes()).ok().map(|s| s.to_string());
    }
    for i in 0..root.child_count() {
        if let Some(child) = root.child(i) {
            if let Some(name) = first_identifier(child, text) {
                return Some(name);
            }
        }
    }
    None
}

/// Whether the subtree rooted at `root` contains a node of `kind`.
fn contains_kind(root: Node, kind: &str) -> bool {
    if root.kind() == kind {
        return true;
    }
    (0..root.child_count()).any(|i| root.child(i).is_some_and(|c| contains_kind(c, kind)))
}

/// Lowercased file extension of `path` (no leading dot).
fn ext_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

/// Entry lines for one Markdown file: one line per heading, indented by
/// level, spanning from the heading to the line before the next heading.
fn map_md_file(text: &str) -> Option<Vec<String>> {
    let headings = md_headings(text);
    let last_line = text.lines().count();
    let mut lines = Vec::new();
    for (i, (level, title, line)) in headings.iter().enumerate() {
        let end = headings
            .get(i + 1)
            .map_or(last_line, |h| h.2.saturating_sub(1));
        lines.push(format!(
            "{}h{level} {title} L{line}-L{end}",
            "  ".repeat(level - 1)
        ));
    }
    (!lines.is_empty()).then_some(lines)
}

/// The headings of a Markdown file in document order as
/// `(level, title, 1-based line)`.
fn md_headings(text: &str) -> Vec<(usize, String, usize)> {
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_md::language()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = tree.walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if let Some((level, title)) = heading_info(node, text) {
            out.push((level, title, node.start_position().row + 1));
        }
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// `(level, title)` when `node` is a Markdown heading. Setext headings are
/// bare children of their enclosing section (not wrapped in one), so the
/// walk collects both kinds wherever they appear.
fn heading_info(node: Node, text: &str) -> Option<(usize, String)> {
    let (level, content) = match node.kind() {
        "atx_heading" => {
            let marker = node.child(0)?;
            let level = marker
                .kind()
                .strip_prefix("atx_h")?
                .strip_suffix("_marker")?;
            (
                level.parse().ok()?,
                node.child_by_field_name("heading_content")?,
            )
        }
        "setext_heading" => {
            let content = node.child_by_field_name("heading_content")?;
            let level = match node.child(1)?.kind() {
                "setext_h1_underline" => 1,
                _ => 2,
            };
            (level, content)
        }
        _ => return None,
    };
    let title = content.utf8_text(text.as_bytes()).ok()?.trim().to_string();
    (!title.is_empty()).then_some((level, title))
}

/// The `(line, kind)` reference hits in one Rust file (1-based lines),
/// classified as `def` / `call` / `type` / `use` / `ref`. `None` when the
/// file does not parse or has no hits.
fn find_rust_references(text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    let file = syn::parse_file(text).ok()?;
    let mut finder = RefFinder {
        symbol,
        hits: Vec::new(),
    };
    finder.visit_file(&file);
    (!finder.hits.is_empty()).then_some(finder.hits)
}

/// AST visitor classifying whole-identifier matches of `symbol`. Comments
/// and string literals are never visited, and matches compare complete
/// identifier tokens (so substrings can never match).
struct RefFinder<'a> {
    symbol: &'a str,
    hits: Vec<(usize, String)>,
}

impl RefFinder<'_> {
    /// Record a hit at the start line of `span`.
    fn record(&mut self, span: Span, kind: &str) {
        self.hits.push((span.start().line, kind.to_string()));
    }
}

impl Visit<'_> for RefFinder<'_> {
    // -- definitions -------------------------------------------------------

    fn visit_item_struct(&mut self, i: &syn::ItemStruct) {
        if i.ident == self.symbol {
            self.record(i.struct_token.span(), "def");
        }
        visit::visit_item_struct(self, i);
    }

    fn visit_item_enum(&mut self, i: &syn::ItemEnum) {
        if i.ident == self.symbol {
            self.record(i.enum_token.span(), "def");
        }
        visit::visit_item_enum(self, i);
    }

    fn visit_item_trait(&mut self, i: &syn::ItemTrait) {
        if i.ident == self.symbol {
            self.record(i.trait_token.span(), "def");
        }
        visit::visit_item_trait(self, i);
    }

    fn visit_item_type(&mut self, i: &syn::ItemType) {
        if i.ident == self.symbol {
            self.record(i.type_token.span(), "def");
        }
        visit::visit_item_type(self, i);
    }

    fn visit_item_const(&mut self, i: &syn::ItemConst) {
        if i.ident == self.symbol {
            self.record(i.const_token.span(), "def");
        }
        visit::visit_item_const(self, i);
    }

    fn visit_item_static(&mut self, i: &syn::ItemStatic) {
        if i.ident == self.symbol {
            self.record(i.static_token.span(), "def");
        }
        visit::visit_item_static(self, i);
    }

    fn visit_item_fn(&mut self, i: &syn::ItemFn) {
        if i.sig.ident == self.symbol {
            self.record(i.sig.fn_token.span(), "def");
        }
        visit::visit_item_fn(self, i);
    }

    fn visit_item_mod(&mut self, i: &syn::ItemMod) {
        if i.ident == self.symbol {
            self.record(i.mod_token.span(), "def");
        }
        visit::visit_item_mod(self, i);
    }

    /// `impl Symbol` / `impl Trait for Symbol` is a definition site. When it
    /// matches, the self type and trait path are consumed (not re-visited).
    fn visit_item_impl(&mut self, i: &syn::ItemImpl) {
        let matched = impl_self_matches(i, self.symbol);
        if matched {
            self.record(i.impl_token.span(), "def");
        }
        visit::visit_generics(self, &i.generics);
        if !matched {
            if let Some((_, path, _)) = &i.trait_ {
                visit::visit_path(self, path);
            }
            visit::visit_type(self, &i.self_ty);
        }
        for member in &i.items {
            visit::visit_impl_item(self, member);
        }
    }

    fn visit_impl_item_fn(&mut self, i: &syn::ImplItemFn) {
        if i.sig.ident == self.symbol {
            self.record(i.sig.fn_token.span(), "def");
        }
        visit::visit_impl_item_fn(self, i);
    }

    fn visit_trait_item_fn(&mut self, i: &syn::TraitItemFn) {
        if i.sig.ident == self.symbol {
            self.record(i.sig.fn_token.span(), "def");
        }
        visit::visit_trait_item_fn(self, i);
    }

    fn visit_impl_item_const(&mut self, i: &syn::ImplItemConst) {
        if i.ident == self.symbol {
            self.record(i.const_token.span(), "def");
        }
        visit::visit_impl_item_const(self, i);
    }

    fn visit_trait_item_const(&mut self, i: &syn::TraitItemConst) {
        if i.ident == self.symbol {
            self.record(i.const_token.span(), "def");
        }
        visit::visit_trait_item_const(self, i);
    }

    fn visit_impl_item_type(&mut self, i: &syn::ImplItemType) {
        if i.ident == self.symbol {
            self.record(i.type_token.span(), "def");
        }
        visit::visit_impl_item_type(self, i);
    }

    fn visit_trait_item_type(&mut self, i: &syn::TraitItemType) {
        if i.ident == self.symbol {
            self.record(i.type_token.span(), "def");
        }
        visit::visit_trait_item_type(self, i);
    }

    /// A struct/union/variant field named `symbol` is a definition.
    fn visit_fields(&mut self, fields: &syn::Fields) {
        if let syn::Fields::Named(named) = fields {
            for field in &named.named {
                if let Some(ident) = field.ident.as_ref().filter(|i| *i == self.symbol) {
                    self.record(ident.span(), "def");
                }
            }
        }
        visit::visit_fields(self, fields);
    }

    // -- uses ---------------------------------------------------------------

    /// A `use` tree whose own segment is `symbol` (module or item import).
    fn visit_use_tree(&mut self, tree: &syn::UseTree) {
        let ident = match tree {
            syn::UseTree::Path(p) => Some(&p.ident),
            syn::UseTree::Name(n) => Some(&n.ident),
            syn::UseTree::Rename(r) => Some(&r.ident),
            syn::UseTree::Glob(_) | syn::UseTree::Group(_) => None,
        };
        if let Some(ident) = ident.filter(|i| *i == self.symbol) {
            self.record(ident.span(), "use");
        }
        visit::visit_use_tree(self, tree);
    }

    // -- calls --------------------------------------------------------------

    /// `symbol(...)` or `Symbol::assoc(...)`: a call. The function path is
    /// consumed; the arguments are still visited.
    fn visit_expr_call(&mut self, e: &syn::ExprCall) {
        if let syn::Expr::Path(ep) = &*e.func {
            let segs = &ep.path.segments;
            let matches = ep.path.leading_colon.is_none()
                && (segs.first().is_some_and(|s| s.ident == self.symbol)
                    || segs.last().is_some_and(|s| s.ident == self.symbol));
            if matches {
                self.record(e.span(), "call");
                for arg in &e.args {
                    visit::visit_expr(self, arg);
                }
                return;
            }
        }
        visit::visit_expr_call(self, e);
    }

    /// `receiver.symbol(...)`: a method call. The receiver and arguments are
    /// still visited.
    fn visit_expr_method_call(&mut self, e: &syn::ExprMethodCall) {
        if e.method == self.symbol {
            self.record(e.span(), "call");
            visit::visit_expr(self, &e.receiver);
            for arg in &e.args {
                visit::visit_expr(self, arg);
            }
            return;
        }
        visit::visit_expr_method_call(self, e);
    }

    // -- types --------------------------------------------------------------

    /// A type path starting with `symbol` (no leading `::`, no qself).
    fn visit_type_path(&mut self, e: &syn::TypePath) {
        if e.qself.is_none()
            && e.path.leading_colon.is_none()
            && e.path
                .segments
                .first()
                .is_some_and(|s| s.ident == self.symbol)
        {
            self.record(e.span(), "type");
            return;
        }
        visit::visit_type_path(self, e);
    }

    /// A struct literal `Symbol { .. }`: a type use. Field values are still
    /// visited.
    fn visit_expr_struct(&mut self, e: &syn::ExprStruct) {
        if e.path.leading_colon.is_none()
            && e.path
                .segments
                .first()
                .is_some_and(|s| s.ident == self.symbol)
        {
            self.record(e.span(), "type");
            for field in &e.fields {
                visit::visit_field_value(self, field);
            }
            return;
        }
        visit::visit_expr_struct(self, e);
    }

    // -- references ---------------------------------------------------------

    /// A bare or qualified path expression whose first segment is `symbol`.
    fn visit_expr_path(&mut self, e: &syn::ExprPath) {
        if e.path.leading_colon.is_none()
            && e.path
                .segments
                .first()
                .is_some_and(|s| s.ident == self.symbol)
        {
            self.record(e.span(), "ref");
            return;
        }
        visit::visit_expr_path(self, e);
    }

    /// A field access `expr.symbol`. The base expression is still visited.
    fn visit_expr_field(&mut self, e: &syn::ExprField) {
        if let syn::Member::Named(ident) = &e.member {
            if ident == self.symbol {
                self.record(e.span(), "ref");
            }
        }
        visit::visit_expr_field(self, e);
    }
}

/// Whether an `impl`'s self type or trait path starts with `symbol`.
fn impl_self_matches(i: &syn::ItemImpl, symbol: &str) -> bool {
    if i.trait_
        .as_ref()
        .is_some_and(|(_, path, _)| path.segments.first().is_some_and(|s| s.ident == symbol))
    {
        return true;
    }
    matches!(
        &*i.self_ty,
        syn::Type::Path(tp)
            if tp.qself.is_none()
                && tp.path.leading_colon.is_none()
                && tp.path.segments.first().is_some_and(|s| s.ident == symbol)
    )
}

/// The `(line, kind)` reference hits in one non-Rust file (1-based lines).
/// `None` when there are no hits. At most one hit per line.
fn find_non_rust_references(path: &Path, text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    match ext_of(path).as_deref() {
        Some("md") | Some("markdown") => find_md_references(text, symbol),
        Some("c") | Some("h") => find_c_references(text, symbol),
        Some("lua") => find_lua_references(text, symbol),
        _ => find_fallback_references(text, symbol),
    }
}

/// Whole-identifier matches in one Lua file: `identifier` nodes (dotted
/// names match their `field` identifiers), skipping comments and strings.
/// Kind is always `ref`. At most one hit per line.
fn find_lua_references(text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    let tree = parse_lua(text)?;
    let root = tree.root_node();
    let mut cursor = tree.walk();
    let mut hits: Vec<(usize, String)> = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "identifier"
            && node.utf8_text(text.as_bytes()).is_ok_and(|t| t == symbol)
            && !in_skipped(node, &["comment", "string"])
        {
            let line = node.start_position().row + 1;
            if !hits.iter().any(|(l, _)| *l == line) {
                hits.push((line, "ref".to_string()));
            }
        }
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    (!hits.is_empty()).then_some(hits)
}

/// Whole-word matches in one text file with heuristic comment/string
/// skipping: an occurrence is skipped when its line prefix contains an
/// unescaped `#` or `//`, or an odd number of unescaped quotes. Kind is
/// `def` on definition-keyword lines, else `ref`. At most one hit per line.
fn find_fallback_references(text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    let mut hits = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let found = word_offsets(line, symbol)
            .into_iter()
            .any(|off| !in_comment_or_string(&line[..off]));
        if found {
            let kind = if is_fallback_entry(line.trim()) {
                "def"
            } else {
                "ref"
            };
            hits.push((idx + 1, kind.to_string()));
        }
    }
    (!hits.is_empty()).then_some(hits)
}

/// Heuristic: does `prefix` end inside a comment (an unescaped `#` or `//`)
/// or a string literal (an odd number of unescaped quotes)?
fn in_comment_or_string(prefix: &str) -> bool {
    let mut in_dquote = false;
    let mut in_squote = false;
    let mut escaped = false;
    let mut chars = prefix.chars().peekable();
    while let Some(c) = chars.next() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_dquote || in_squote => escaped = true,
            '"' if !in_squote => in_dquote = !in_dquote,
            '\'' if !in_dquote => in_squote = !in_squote,
            '#' if !in_dquote && !in_squote => return true,
            '/' if !in_dquote && !in_squote && chars.peek() == Some(&'/') => return true,
            _ => {}
        }
    }
    in_dquote || in_squote
}

/// Whole-identifier matches in one C file: `identifier` and
/// `type_identifier` nodes, skipping string literals and comments. Kinds:
/// `def` (function name in a declarator), `call` (direct callee), `type`
/// (type name), else `ref`. At most one hit per line.
fn find_c_references(text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    let tree = parse_c(text)?;
    let root = tree.root_node();
    let mut cursor = tree.walk();
    let mut hits: Vec<(usize, String)> = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "identifier" || node.kind() == "type_identifier" {
            let matches = node.utf8_text(text.as_bytes()).is_ok_and(|t| t == symbol);
            if matches && !in_skipped(node, &["string_literal", "comment"]) {
                let line = node.start_position().row + 1;
                if !hits.iter().any(|(l, _)| *l == line) {
                    let kind = match node.kind() {
                        "type_identifier" => "type",
                        _ => match node.parent().map(|p| p.kind()) {
                            Some("call_expression") => "call",
                            Some("function_declarator") => "def",
                            _ => "ref",
                        },
                    };
                    hits.push((line, kind.to_string()));
                }
            }
        }
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    (!hits.is_empty()).then_some(hits)
}

/// Whether `node` has an ancestor of one of the given kinds.
fn in_skipped(node: Node, kinds: &[&str]) -> bool {
    let mut parent = node.parent();
    while let Some(anc) = parent {
        if kinds.iter().any(|k| anc.kind() == *k) {
            return true;
        }
        parent = anc.parent();
    }
    false
}

/// Whole-word matches in one Markdown file: prose lines only — lines inside
/// fenced code blocks or inline code spans are skipped. Kind is `ref`.
/// Inline content is opaque to the block grammar, so each `inline` node is
/// re-parsed with the inline grammar to locate `code_span`s.
fn find_md_references(text: &str, symbol: &str) -> Option<Vec<(usize, String)>> {
    let bytes = text.as_bytes();
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_md::language()).is_err() {
        return None;
    }
    let tree = parser.parse(text, None)?;
    let mut inline_parser = Parser::new();
    if inline_parser
        .set_language(&tree_sitter_md::inline_language())
        .is_err()
    {
        return None;
    }
    let mut code: Vec<(usize, usize)> = Vec::new();
    let mut cursor = tree.walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "fenced_code_block" => {
                code.push((node.start_position().row + 1, node.end_position().row + 1));
            }
            "inline" => {
                let Some(inline_text) = node.utf8_text(bytes).ok() else {
                    continue;
                };
                let Some(inline_tree) = inline_parser.parse(inline_text, None) else {
                    continue;
                };
                let mut icursor = inline_tree.walk();
                let mut istack = vec![inline_tree.root_node()];
                while let Some(inode) = istack.pop() {
                    if inode.kind() == "code_span" {
                        code.push((
                            node.start_position().row + inode.start_position().row + 1,
                            node.start_position().row + inode.end_position().row + 1,
                        ));
                    }
                    let children: Vec<Node> = inode.named_children(&mut icursor).collect();
                    for child in children.into_iter().rev() {
                        istack.push(child);
                    }
                }
            }
            _ => {}
        }
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    let mut hits = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let n = idx + 1;
        if code.iter().any(|&(a, b)| n >= a && n <= b) {
            continue;
        }
        if !word_offsets(line, symbol).is_empty() {
            hits.push((n, "ref".to_string()));
        }
    }
    (!hits.is_empty()).then_some(hits)
}

/// Byte offsets of the whole-word occurrences of `symbol` in `line`: both
/// neighbors must be outside `[A-Za-z0-9_]` (the line edges count).
fn word_offsets(line: &str, symbol: &str) -> Vec<usize> {
    let mut out = Vec::new();
    if symbol.is_empty() {
        return out;
    }
    for (off, _) in line.match_indices(symbol) {
        let before_ok = off == 0 || !line[..off].chars().next_back().is_some_and(is_ident_char);
        let after_ok = off + symbol.len() >= line.len()
            || !line[off + symbol.len()..]
                .chars()
                .next()
                .is_some_and(is_ident_char);
        if before_ok && after_ok {
            out.push(off);
        }
    }
    out
}

/// Whether `c` can be part of an identifier.
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests;
