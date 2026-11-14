//! Symbols and import specifiers for TypeScript, TSX and JavaScript.

use super::{Extracted, Symbol, first_line, node_text, tidy};
use tree_sitter::{Node, Tree};

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let mut out = Extracted::default();
    top_level(tree.root_node(), src, &mut out.symbols);
    imports(tree.root_node(), src, &mut out.imports);
    out
}

/// Statements of the program; statements inside a top-level error node are still looked at.
fn top_level(node: Node, src: &[u8], out: &mut Vec<Symbol>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.is_error() {
            top_level(child, src, out);
        } else if child.kind() == "export_statement" {
            if let Some(decl) = child.child_by_field_name("declaration") {
                declaration(decl, child, true, src, out);
            } else if let Some(value) = child.child_by_field_name("value") {
                default_export(value, child, src, out);
            }
        } else {
            declaration(child, child, false, src, out);
        }
    }
}

/// `export default function …` or `export default class …` given as an expression.
fn default_export(value: Node, outer: Node, src: &[u8], out: &mut Vec<Symbol>) {
    let name = || {
        value
            .child_by_field_name("name")
            .map_or("default".to_string(), |n| node_text(src, n))
    };
    match value.kind() {
        "function_expression" | "function" | "generator_function" => {
            out.push(with_body("function", name(), value, outer, true, src));
        }
        "class" => class(name(), value, outer, true, src, out),
        _ => {}
    }
}

/// One declaration; `outer` is the statement that holds it (the export, if any).
fn declaration(decl: Node, outer: Node, exported: bool, src: &[u8], out: &mut Vec<Symbol>) {
    let name = |d: Node| d.child_by_field_name("name").map(|n| node_text(src, n));
    match decl.kind() {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(n) = name(decl) {
                out.push(with_body("function", n, decl, outer, exported, src));
            }
        }
        "class_declaration" | "abstract_class_declaration" => {
            if let Some(n) = name(decl) {
                class(n, decl, outer, exported, src, out);
            }
        }
        "interface_declaration" => {
            if let Some(n) = name(decl) {
                out.push(with_body("interface", n, decl, outer, exported, src));
            }
        }
        "enum_declaration" => {
            if let Some(n) = name(decl) {
                out.push(with_body("enum", n, decl, outer, exported, src));
            }
        }
        "type_alias_declaration" => {
            if let Some(n) = name(decl) {
                out.push(first_line_symbol("type", n, outer, exported, src));
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut cursor = decl.walk();
            for d in decl.named_children(&mut cursor) {
                if d.kind() != "variable_declarator" {
                    continue;
                }
                // Destructuring patterns are skipped.
                let Some(n) = d
                    .child_by_field_name("name")
                    .filter(|n| n.kind() == "identifier")
                else {
                    continue;
                };
                let is_function = d.child_by_field_name("value").is_some_and(|v| {
                    matches!(
                        v.kind(),
                        "arrow_function"
                            | "function_expression"
                            | "function"
                            | "generator_function"
                    )
                });
                let kind = if is_function { "function" } else { "const" };
                out.push(first_line_symbol(
                    kind,
                    node_text(src, n),
                    outer,
                    exported,
                    src,
                ));
            }
        }
        _ => {}
    }
}

/// The class and its methods, getters, setters and constructor.
fn class(name: String, decl: Node, outer: Node, exported: bool, src: &[u8], out: &mut Vec<Symbol>) {
    out.push(with_body("class", name.clone(), decl, outer, exported, src));
    let Some(body) = decl.child_by_field_name("body") else {
        return;
    };
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        if member.kind() != "method_definition" {
            continue;
        }
        if let Some(n) = member.child_by_field_name("name") {
            let mut s = with_body("method", node_text(src, n), member, member, exported, src);
            s.parent = Some(name.clone());
            out.push(s);
        }
    }
}

/// A symbol whose signature is the text from the start of `outer` to the body's `{`.
fn with_body(
    kind: &'static str,
    name: String,
    decl: Node,
    outer: Node,
    exported: bool,
    src: &[u8],
) -> Symbol {
    let signature = match decl.child_by_field_name("body") {
        Some(body) => tidy(&String::from_utf8_lossy(
            &src[outer.start_byte()..body.start_byte()],
        )),
        None => first_line(src, outer),
    };
    symbol(kind, name, signature, outer, exported, src)
}

fn first_line_symbol(
    kind: &'static str,
    name: String,
    outer: Node,
    exported: bool,
    src: &[u8],
) -> Symbol {
    symbol(kind, name, first_line(src, outer), outer, exported, src)
}

fn symbol(
    kind: &'static str,
    name: String,
    signature: String,
    outer: Node,
    exported: bool,
    src: &[u8],
) -> Symbol {
    Symbol {
        name,
        kind,
        parent: None,
        signature,
        start_line: outer.start_position().row + 1,
        end_line: outer.end_position().row + 1,
        exported,
        doc: doc(outer, src),
    }
}

/// The first text line of the `/** … */` block or run of `//` lines directly above `node`.
fn doc(node: Node, src: &[u8]) -> Option<String> {
    let mut comment = node.prev_sibling().filter(|c| is_above(*c, node))?;
    if comment.kind() != "comment" || is_trailing(comment) {
        return None;
    }
    let text = node_text(src, comment);
    if text.starts_with("/**") {
        let inner = text.trim_start_matches("/**").trim_end_matches("*/");
        return inner
            .lines()
            .map(|l| l.trim().trim_start_matches('*').trim())
            .find(|l| !l.is_empty())
            .map(str::to_string);
    }
    if !text.starts_with("//") {
        return None;
    }
    // Walk up to the first line of a run of `//` comments.
    while let Some(prev) = comment.prev_sibling() {
        if prev.kind() == "comment"
            && is_above(prev, comment)
            && node_text(src, prev).starts_with("//")
            && !is_trailing(prev)
        {
            comment = prev;
        } else {
            break;
        }
    }
    let mut lines = Vec::new();
    let mut c = Some(comment);
    while let Some(n) = c {
        if n.id() == node.id() {
            break;
        }
        lines.push(node_text(src, n));
        c = n.next_sibling();
    }
    lines
        .iter()
        .map(|l| l.trim_start_matches('/').trim().to_string())
        .find(|l| !l.is_empty())
}

/// `a` ends on the line just above the line `b` starts on.
fn is_above(a: Node, b: Node) -> bool {
    a.end_position().row + 1 == b.start_position().row
}

/// A comment that follows code on the same line.
fn is_trailing(comment: Node) -> bool {
    comment
        .prev_sibling()
        .is_some_and(|p| p.end_position().row == comment.start_position().row)
}

/// Every module specifier written as a string literal in an import, re-export, dynamic
/// `import()` or `require()`.
fn imports(root: Node, src: &[u8], out: &mut Vec<String>) {
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "import_statement" | "export_statement" => {
                if let Some(s) = node.child_by_field_name("source") {
                    push_string(s, src, out);
                }
            }
            "call_expression" => {
                let callee = node.child_by_field_name("function");
                let is_import = callee.is_some_and(|f| {
                    f.kind() == "import"
                        || (f.kind() == "identifier" && &src[f.byte_range()] == b"require")
                });
                if is_import
                    && let Some(arg) = node
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                {
                    push_string(arg, src, out);
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn push_string(node: Node, src: &[u8], out: &mut Vec<String>) {
    if node.kind() != "string" {
        return;
    }
    let text = node_text(src, node);
    // By character: a string with no closing quote ends in whatever was typed.
    let mut chars = text.chars();
    if let (Some(open), Some(close)) = (chars.next(), chars.next_back())
        && close == open
    {
        out.push(chars.as_str().to_string());
    }
}
