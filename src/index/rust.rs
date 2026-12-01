//! Symbols for Rust: the items of the file, of inline modules, and of `impl` and `trait` blocks.
//! Function bodies are not walked; fields and variants are not read. Imports and uses are
//! `rust_uses`'.

use super::{Symbol, node_text, tidy};
use tree_sitter::{Node, Tree};

/// The format of the rows the indexer writes for Rust contents, its symbols here and its
/// imports and uses in `rust_uses`, recorded per language in `index.db` (decision 0067): raise
/// it by one with any change to them, and pin the new digest in `tests/it/extractor_safety.rs`
/// (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 3;

/// What holds a list of items.
#[derive(Clone)]
enum Holder {
    /// The file, or the inline module of that name.
    Module(Option<String>),
    /// An `impl` block: the implemented type's last path segment, whether it implements a
    /// trait, and whether the block is test code (`#[cfg(test)] impl`).
    Impl {
        ty: String,
        of_trait: bool,
        test: bool,
    },
    /// A `trait` block: its name and whether the trait is exported.
    Trait { name: String, exported: bool },
}

/// The symbols, and beside each the id of the node it was made from.
pub(super) struct Found {
    pub symbols: Vec<Symbol>,
    pub nodes: Vec<usize>,
    /// The symbols (by position) under `#[cfg(test)]`.
    pub tests: Vec<u32>,
    /// Whether all of the file is test code: `#![cfg(test)]` at its top (fifth audit V11).
    pub whole_file: bool,
}

pub(super) fn symbols(tree: &Tree, src: &[u8]) -> Found {
    let mut out = Found {
        symbols: Vec::new(),
        nodes: Vec::new(),
        tests: Vec::new(),
        whole_file: named_children(tree.root_node()).iter().any(|&n| {
            n.kind() == "inner_attribute_item"
                && attribute(n, src).is_some_and(|(attr, path)| {
                    path == "cfg"
                        && attr
                            .child_by_field_name("arguments")
                            .is_some_and(|a| cfg_has_test(&node_text(src, a)))
                })
        }),
    };
    // Items still to look at, the next one last: an explicit stack, since modules can nest
    // deeper than a thread's stack.
    let mut todo: Vec<(Node, Holder, Above)> = items(tree.root_node(), src)
        .into_iter()
        .rev()
        .map(|(n, a)| (n, Holder::Module(None), a))
        .collect();
    while let Some((node, holder, above)) = todo.pop() {
        let inner = item(node, &holder, above, src, &mut out);
        if let Some((body, h)) = inner {
            todo.extend(
                items(body, src)
                    .into_iter()
                    .rev()
                    .map(|(n, a)| (n, h.clone(), a)),
            );
        }
    }
    out
}

/// One item: its symbol pushed to `out`, and the body whose items are walked next with their
/// holder, if any.
fn item<'t>(
    node: Node<'t>,
    holder: &Holder,
    above: Above,
    src: &[u8],
    out: &mut Found,
) -> Option<(Node<'t>, Holder)> {
    let in_block = !matches!(holder, Holder::Module(_));
    let kind = match node.kind() {
        "function_item" | "function_signature_item" if in_block => "method",
        "function_item" | "function_signature_item" => "function",
        "const_item" => "const",
        "type_item" | "associated_type" => "type",
        "static_item" if !in_block => "static",
        "struct_item" | "union_item" if !in_block => "struct",
        "enum_item" if !in_block => "enum",
        "trait_item" if !in_block => "trait",
        "mod_item" if !in_block => "module",
        "macro_definition" if !in_block => "macro",
        "impl_item" if !in_block => {
            let ty = last_segment(node.child_by_field_name("type")?, src);
            let of_trait = node.child_by_field_name("trait").is_some();
            return Some((
                node.child_by_field_name("body")?,
                Holder::Impl {
                    ty,
                    of_trait,
                    test: above.cfg_test,
                },
            ));
        }
        _ => return None,
    };
    let name = node_text(src, node.child_by_field_name("name")?);
    let exported = match holder {
        Holder::Impl { of_trait: true, .. } => true,
        Holder::Trait { exported, .. } => *exported,
        _ if kind == "macro" => above.macro_export,
        _ => is_pub(node, src),
    };
    let parent = match holder {
        Holder::Module(m) => m.clone(),
        Holder::Impl { ty, .. } => Some(ty.clone()),
        Holder::Trait { name, .. } => Some(name.clone()),
    };
    // A `#[test]` function, or an item of a `#[cfg(test)] impl` (fifth audit U4).
    let test = above.cfg_test
        || (above.test_fn && kind == "function")
        || matches!(holder, Holder::Impl { test: true, .. });
    if test {
        out.tests.push(out.symbols.len() as u32);
    }
    out.nodes.push(node.id());
    out.symbols.push(Symbol {
        name: name.clone(),
        kind,
        parent,
        signature: signature(node, kind, src),
        start_line: above.start_row.unwrap_or(node.start_position().row) + 1,
        end_line: node.end_position().row + 1,
        exported,
        doc: above.doc,
    });
    let body = node.child_by_field_name("body")?;
    match kind {
        "module" => Some((body, Holder::Module(Some(name)))),
        "trait" => Some((body, Holder::Trait { name, exported })),
        _ => None,
    }
}

/// The items of an item list (the file, or a `{ … }` body), those inside an error node (at any
/// depth) included, each with what the attributes and doc comments above it say; those are not
/// items themselves.
fn items<'t>(list: Node<'t>, src: &[u8]) -> Vec<(Node<'t>, Above)> {
    let named = named_children(list);
    let mut out = Vec::new();
    for (i, &node) in named.iter().enumerate() {
        if !matches!(
            node.kind(),
            "attribute_item" | "line_comment" | "block_comment"
        ) {
            out.push((node, above(&named[..i], node, src)));
        }
    }
    out
}

/// The named children of `list`, those inside an error node (at any depth) included. A cursor
/// walk: error nodes can nest deeper than a thread's stack.
fn named_children(list: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = list.walk();
    if !cursor.goto_first_child() {
        return out;
    }
    loop {
        let node = cursor.node();
        if node.is_error() {
            if cursor.goto_first_child() {
                continue;
            }
        } else if node.is_named() {
            out.push(node);
        }
        while !cursor.goto_next_sibling() {
            // A cursor does not leave the node it was made from.
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// The text from the item's first token (after its attributes) to its body's `{`, or to its
/// end without the final `;`. A `const`, `static` or `type` alias gives its first line, as
/// TypeScript's constants do.
fn signature(node: Node, kind: &str, src: &[u8]) -> String {
    let end = match node.child_by_field_name("body") {
        Some(b) if b.kind() != "ordered_field_declaration_list" => b.start_byte(),
        _ => node.end_byte(),
    };
    let text = String::from_utf8_lossy(&src[node.start_byte()..end]);
    let text = if matches!(kind, "const" | "static") || node.kind() == "type_item" {
        text.lines().next().unwrap_or("").to_string()
    } else if kind == "macro" {
        // `macro_rules! name`, without its rules.
        let name_end = node
            .child_by_field_name("name")
            .map_or(end, |n| n.end_byte());
        String::from_utf8_lossy(&src[node.start_byte()..name_end]).into_owned()
    } else {
        text.into_owned()
    };
    tidy(text.trim_end().trim_end_matches(';'))
}

/// A plain `pub`, not `pub(crate)`, `pub(super)` or `pub(in …)`.
fn is_pub(node: Node, src: &[u8]) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|c| c.kind() == "visibility_modifier" && node_text(src, c) == "pub")
}

/// The type an `impl` is for: its last path segment without generics (`a::B<T>` gives `B`,
/// `&Foo` gives `Foo`).
pub(super) fn last_segment(mut ty: Node, src: &[u8]) -> String {
    // A loop: `&&&…T` can nest deeper than a thread's stack.
    while matches!(
        ty.kind(),
        "generic_type" | "reference_type" | "pointer_type"
    ) && let Some(inner) = ty.child_by_field_name("type")
    {
        ty = inner;
    }
    match ty.kind() {
        "scoped_type_identifier" | "scoped_identifier" => ty
            .child_by_field_name("name")
            .map_or_else(|| tidy(&node_text(src, ty)), |n| node_text(src, n)),
        _ => tidy(&node_text(src, ty)),
    }
}

/// What the outer attributes and doc comments directly above an item say.
struct Above {
    /// The row of the topmost attribute, when there is one: an item's lines start there.
    start_row: Option<usize>,
    /// The first text line of the outer doc comments (`///`, `/** */`).
    doc: Option<String>,
    /// Whether one attribute is `#[macro_export]`, with or without arguments.
    macro_export: bool,
    /// Whether one attribute makes the item test code: a `cfg` whose predicate holds `test`
    /// outside a `not(…)` (`#[cfg(test)]`, `#[cfg(all(test, …))]`, `#[cfg(any(test, …))]`).
    cfg_test: bool,
    /// Whether one attribute is a test function's: its path's last segment is `test`,
    /// `rstest` or `test_case` (`#[test]`, `#[tokio::test]`, `#[rstest]`, `#[test_case(1)]`).
    test_fn: bool,
}

/// The attribute of an `attribute_item`, and its path's text.
fn attribute<'t>(item: Node<'t>, src: &[u8]) -> Option<(Node<'t>, String)> {
    let attr = item.named_child(0)?;
    let path = attr.named_child(0)?;
    Some((attr, node_text(src, path)))
}

/// Whether the `cfg` predicate `text` (its parentheses included) holds `test` outside a
/// `not(…)`: alone or inside `all(…)` or `any(…)`. `any(test, feature = "x")` counts, although
/// it also holds outside tests (fifth audit V11).
fn cfg_has_test(text: &str) -> bool {
    // Per open parenthesis, whether the text outside it was inside a `not(…)`; a string is
    // skipped.
    let mut stack: Vec<bool> = Vec::new();
    let mut word = String::new();
    let mut found = false;
    let mut chars = text.chars();
    let mut negated = false;
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        let w = std::mem::take(&mut word);
        match c {
            '"' => {
                // Up to the closing quote, escapes skipped.
                while let Some(s) = chars.next() {
                    match s {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '(' => {
                stack.push(negated);
                negated = negated || w == "not";
            }
            ')' => {
                if w == "test" && !negated && !stack.is_empty() {
                    found = true;
                }
                negated = stack.pop().unwrap_or(false);
            }
            _ => {
                if w == "test" && !negated && !stack.is_empty() {
                    found = true;
                }
            }
        }
    }
    found
}

/// What the attributes and outer doc comments above `node` say, from `before`, the nodes before
/// it in its list. The lines, the doc and `#[macro_export]` come from the run of them each on
/// the line just above the next (or on the item's own line); test code from every attribute
/// above it, with comments or blank lines between them (fifth audit U4). Not through
/// `prev_sibling`: tree-sitter finds a node's parent from the root, so each call costs the
/// node's depth and deeply nested modules took quadratic time (fourth audit L3).
fn above(before: &[Node], node: Node, src: &[u8]) -> Above {
    let mut found = Above {
        start_row: None,
        doc: None,
        macro_export: false,
        cfg_test: false,
        test_fn: false,
    };
    for &prev in before.iter().rev() {
        match prev.kind() {
            "attribute_item" => {
                let Some((attr, path)) = attribute(prev, src) else {
                    continue;
                };
                if path == "cfg"
                    && let Some(args) = attr.child_by_field_name("arguments")
                {
                    found.cfg_test |= cfg_has_test(&node_text(src, args));
                }
                found.test_fn |= matches!(
                    path.rsplit("::").next(),
                    Some("test" | "rstest" | "test_case")
                );
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
    }
    let mut docs = Vec::new();
    let mut next = node;
    for &prev in before.iter().rev() {
        if last_row(prev) + 1 < next.start_position().row {
            break;
        }
        match prev.kind() {
            "attribute_item" => {
                found.start_row = Some(prev.start_position().row);
                // The attribute's path, so `#[macro_export(local_inner_macros)]` counts too
                // (fourth audit L5).
                found.macro_export |=
                    attribute(prev, src).is_some_and(|(_, p)| p == "macro_export");
            }
            "line_comment" | "block_comment" if prev.child_by_field_name("outer").is_some() => {
                docs.extend(prev.child_by_field_name("doc"));
            }
            _ => break,
        }
        next = prev;
    }
    found.doc = docs
        .iter()
        .rev()
        .flat_map(|d| {
            node_text(src, *d)
                .lines()
                .map(|l| tidy(l.trim().trim_start_matches('*')))
                .collect::<Vec<_>>()
        })
        .find(|l| !l.is_empty());
    found
}

/// The last row holding a character of `node`: a line comment ends at the start of the next
/// row.
fn last_row(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row {
        end.row - 1
    } else {
        end.row
    }
}
