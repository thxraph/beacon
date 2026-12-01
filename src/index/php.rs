//! Symbols for PHP: functions, classes, interfaces, traits and enums, and their methods.
//! Function bodies are not walked; namespaces, constants, properties, enum cases, closures and
//! anonymous classes are not read.

use super::{Symbol, node_text, tidy};
use tree_sitter::{Node, Tree};

/// The format of the rows the indexer writes for PHP contents, its symbols here and its
/// imports and uses in `php_uses`, recorded per language in `index.db` (decision 0067): raise
/// it by one with any change to them, and pin the new digest in `tests/it/extractor_safety.rs`
/// (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 3;

/// Declarations at the file's level, in namespace blocks and in `if` blocks there, and the
/// methods of the classes, interfaces, traits and enums among them. A walk with its own stack,
/// in source order; each node carries the name of the class-like whose body holds it. Beside
/// each symbol, the id of its node.
pub(super) fn symbols(tree: &Tree, src: &[u8]) -> (Vec<Symbol>, Vec<usize>) {
    let mut out = Vec::new();
    let mut nodes = Vec::new();
    let mut stack: Vec<(Node, Option<String>)> = Vec::new();
    push_children(tree.root_node(), &None, &mut stack);
    while let Some((node, parent)) = stack.pop() {
        let kind = match node.kind() {
            "function_definition" => "function",
            "method_declaration" if parent.is_some() => "method",
            "class_declaration" => "class",
            "interface_declaration" => "interface",
            "trait_declaration" => "trait",
            "enum_declaration" => "enum",
            "namespace_definition"
            | "compound_statement"
            | "if_statement"
            | "else_if_clause"
            | "else_clause"
            | "colon_block"
            | "ERROR" => {
                push_children(node, &parent, &mut stack);
                continue;
            }
            _ => continue,
        };
        let Some(name) = node.child_by_field_name("name").map(|n| node_text(src, n)) else {
            continue;
        };
        let method = kind == "method";
        out.push(Symbol {
            name: name.clone(),
            kind,
            parent: if method { parent.clone() } else { None },
            signature: signature(node, src),
            start_line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
            exported: !method || is_public(node, src),
            doc: doc(node, src),
        });
        nodes.push(node.id());
        if !method
            && kind != "function"
            && let Some(body) = node.child_by_field_name("body")
        {
            push_children(body, &Some(name), &mut stack);
        }
    }
    (out, nodes)
}

/// Pushes `node`'s named children so that the first is popped first.
fn push_children<'t>(
    node: Node<'t>,
    parent: &Option<String>,
    stack: &mut Vec<(Node<'t>, Option<String>)>,
) {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();
    stack.extend(children.into_iter().rev().map(|c| (c, parent.clone())));
}

/// From the first token after the attributes (and any comment after them) to the body's `{`,
/// or to the end without the final `;` (an abstract or interface method).
fn signature(node: Node, src: &[u8]) -> String {
    let start = after_attributes(node).map_or(node.start_byte(), |(first, _)| first.start_byte());
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    let text = String::from_utf8_lossy(&src[start..end.max(start)]);
    tidy(text.trim_end().trim_end_matches(';'))
}

/// Not `private` or `protected`: PHP members are public without a modifier.
fn is_public(node: Node, src: &[u8]) -> bool {
    let mut cursor = node.walk();
    !node.children(&mut cursor).any(|c| {
        c.kind() == "visibility_modifier" && {
            let v = node_text(src, c).to_ascii_lowercase();
            v.starts_with("private") || v.starts_with("protected")
        }
    })
}

/// The declaration's first token after its attributes and the comments that follow them, and
/// the last of those comments; `None` without attributes. The comments are not the signature's
/// (fourth audit L2).
fn after_attributes(node: Node) -> Option<(Node, Option<Node>)> {
    let attributes = node.child_by_field_name("attributes")?;
    let mut cursor = node.walk();
    let mut comment = None;
    for c in node
        .children(&mut cursor)
        .skip_while(|c| *c != attributes)
        .skip(1)
    {
        if c.kind() != "comment" {
            return Some((c, comment));
        }
        comment = Some(c);
    }
    None
}

/// The first text line of the `/** … */` block that ends on the line above `node`, else of one
/// between its attributes and the declaration (fourth audit L2).
fn doc(node: Node, src: &[u8]) -> Option<String> {
    above(node, src).or_else(|| docblock(after_attributes(node)?.1?, src))
}

fn above(node: Node, src: &[u8]) -> Option<String> {
    let comment = node.prev_sibling()?;
    if comment.kind() != "comment"
        || comment.end_position().row + 1 != node.start_position().row
        || comment
            .prev_sibling()
            .is_some_and(|p| p.end_position().row == comment.start_position().row)
    {
        return None;
    }
    docblock(comment, src)
}

/// The first text line of `comment` when it is a `/** … */` block.
fn docblock(comment: Node, src: &[u8]) -> Option<String> {
    let text = node_text(src, comment);
    text.strip_prefix("/**")?
        .trim_end_matches("*/")
        .lines()
        .map(|l| l.trim().trim_start_matches('*').trim())
        .find(|l| !l.is_empty())
        .map(tidy)
}
