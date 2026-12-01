//! Symbols for shell scripts: function definitions.

use super::{Symbol, node_text, tidy};
use tree_sitter::{Node, Tree};

/// The format of the rows the indexer writes for Shell contents, recorded per language in
/// `index.db` (decision 0067): raise it by one with any change to them, and pin the new digest
/// in `tests/it/extractor_safety.rs` (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 1;

pub(super) fn symbols(tree: &Tree, src: &[u8]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut cursor = tree.root_node().walk();
    loop {
        let node = cursor.node();
        if node.kind() == "function_definition" {
            if let Some(name) = node.child_by_field_name("name") {
                out.push(Symbol {
                    name: node_text(src, name),
                    kind: "function",
                    parent: None,
                    signature: signature(node, src),
                    start_line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: true,
                    doc: doc(node, src),
                });
            }
        } else if cursor.goto_first_child() {
            // Function bodies are not walked.
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// The definition up to its body: `name()`, `function name`, `function name()`.
fn signature(node: Node, src: &[u8]) -> String {
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    tidy(&String::from_utf8_lossy(&src[node.start_byte()..end]))
}

/// The first text line of the run of `#` lines directly above `node`, the shebang left out.
fn doc(node: Node, src: &[u8]) -> Option<String> {
    let mut lines = Vec::new();
    let mut below = node;
    while let Some(c) = below.prev_sibling() {
        let text = node_text(src, c);
        if c.kind() != "comment"
            || c.end_position().row + 1 != below.start_position().row
            || c.prev_sibling()
                .is_some_and(|p| p.end_position().row == c.start_position().row)
            || (c.start_position().row == 0 && text.starts_with("#!"))
        {
            break;
        }
        lines.push(text);
        below = c;
    }
    lines
        .iter()
        .rev()
        .map(|l| tidy(l.trim_start_matches('#')))
        .find(|l| !l.is_empty())
}
