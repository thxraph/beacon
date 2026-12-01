//! Symbols for Python: functions, classes and their methods.

use super::{Symbol, first_line, node_text, tidy};
use tree_sitter::{Node, Tree};

/// The format of the rows the indexer writes for Python contents, its symbols here and its
/// imports and uses in `python_uses`, recorded per language in `index.db` (decision 0067): raise
/// it by one with any change to them, and pin the new digest in `tests/it/extractor_safety.rs`
/// (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 3;

/// The enclosing class of a node being walked: its name and whether it is exported.
type Class = Option<(String, bool)>;

/// A file's symbols, with the id of each one's node (the decorated definition holding it, if
/// any).
#[derive(Default)]
pub(super) struct Found {
    pub symbols: Vec<Symbol>,
    pub nodes: Vec<usize>,
}

/// Definitions at module level and in class bodies, also under `if`, `try` and `with` blocks
/// there; function bodies are not walked. A walk with its own stack, in source order.
pub(super) fn symbols(tree: &Tree, src: &[u8]) -> Found {
    let mut out = Found::default();
    let mut stack: Vec<(Node, Class)> = Vec::new();
    push_children(tree.root_node(), &None, &mut stack);
    while let Some((node, class)) = stack.pop() {
        match node.kind() {
            "function_definition" | "class_definition" => {
                definition(node, node, &class, src, &mut out, &mut stack);
            }
            "decorated_definition" => {
                if let Some(def) = node.child_by_field_name("definition") {
                    definition(def, node, &class, src, &mut out, &mut stack);
                }
            }
            "if_statement"
            | "elif_clause"
            | "else_clause"
            | "try_statement"
            | "except_clause"
            | "except_group_clause"
            | "finally_clause"
            | "with_statement"
            | "block"
            | "ERROR" => push_children(node, &class, &mut stack),
            _ => {}
        }
    }
    out
}

/// Pushes `node`'s named children so that the first is popped first.
fn push_children<'t>(node: Node<'t>, class: &Class, stack: &mut Vec<(Node<'t>, Class)>) {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();
    stack.extend(children.into_iter().rev().map(|c| (c, class.clone())));
}

/// One `def` or `class`; `outer` is the decorated definition holding it, if any, whose lines
/// are the symbol's. A class's body is pushed to be walked with the class as parent.
fn definition<'t>(
    def: Node<'t>,
    outer: Node<'t>,
    class: &Class,
    src: &[u8],
    out: &mut Found,
    stack: &mut Vec<(Node<'t>, Class)>,
) {
    let Some(name) = def.child_by_field_name("name").map(|n| node_text(src, n)) else {
        return;
    };
    let public = !name.starts_with('_');
    let is_class = def.kind() == "class_definition";
    let (kind, exported) = match class {
        _ if is_class => ("class", public && class.as_ref().is_none_or(|c| c.1)),
        // `__init__` is the constructor, exported with its class as TypeScript's is.
        Some((_, class_exported)) => ("method", *class_exported && (public || name == "__init__")),
        None => ("function", public),
    };
    out.nodes.push(outer.id());
    out.symbols.push(Symbol {
        name: name.clone(),
        kind,
        parent: class.as_ref().map(|c| c.0.clone()),
        signature: signature(def, src),
        start_line: outer.start_position().row + 1,
        end_line: outer.end_position().row + 1,
        exported,
        doc: docstring(def, src),
    });
    if is_class && let Some(body) = def.child_by_field_name("body") {
        push_children(body, &Some((name, exported)), stack);
    }
}

/// From `def`, `async def` or `class` to the `:` before the body, tidied.
fn signature(def: Node, src: &[u8]) -> String {
    let mut cursor = def.walk();
    let colon = def.children(&mut cursor).filter(|c| c.kind() == ":").last();
    match colon {
        Some(c) => tidy(&String::from_utf8_lossy(
            &src[def.start_byte()..c.start_byte()],
        )),
        None => first_line(src, def),
    }
}

/// The first text line of the docstring: the string that is the body's first statement.
fn docstring(def: Node, src: &[u8]) -> Option<String> {
    let body = def.child_by_field_name("body")?;
    let mut cursor = body.walk();
    let first = body
        .named_children(&mut cursor)
        .find(|c| c.kind() != "comment")?;
    if first.kind() != "expression_statement" || first.named_child_count() != 1 {
        return None;
    }
    let string = first.named_child(0).filter(|s| s.kind() == "string")?;
    let text = node_text(src, string);
    let text = text.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let quotes = if text.starts_with("\"\"\"") || text.starts_with("'''") {
        3
    } else {
        1
    };
    let (quote, rest) = (text.get(..quotes)?, text.get(quotes..)?);
    // A string with no closing quote ends in whatever was typed.
    let inner = rest.strip_suffix(quote).unwrap_or(rest);
    inner
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(tidy)
}
