//! Symbols for SQL: tables, functions, procedures, views, indexes and types.

use super::{Symbol, first_line, node_text};
use tree_sitter::{Node, Tree};

/// The format of the rows the indexer writes for SQL contents, recorded per language in
/// `index.db` (decision 0067): raise it by one with any change to them, and pin the new digest
/// in `tests/it/extractor_safety.rs` (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 1;

pub(super) fn symbols(tree: &Tree, src: &[u8]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut cursor = tree.root_node().walk();
    loop {
        let node = cursor.node();
        let kind = match node.kind() {
            "create_table" => Some("table"),
            "create_function" | "create_procedure" => Some("function"),
            "create_view" | "create_materialized_view" => Some("view"),
            "create_index" => Some("index"),
            "create_type" => Some("type"),
            _ => None,
        };
        if let Some(kind) = kind {
            if let Some(name) = name(node, src) {
                out.push(Symbol {
                    name,
                    kind,
                    parent: None,
                    signature: first_line(src, node),
                    start_line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: true,
                    doc: None,
                });
            }
        } else if cursor.goto_first_child() {
            // Bodies of the statements above are not walked.
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// `schema.name` or `name`, with identifier quotes removed. An index's name is its `column`
/// field in this grammar; every other statement names an object reference.
fn name(node: Node, src: &[u8]) -> Option<String> {
    if node.kind() == "create_index" {
        return node
            .child_by_field_name("column")
            .map(|n| unquote(&node_text(src, n)));
    }
    let mut cursor = node.walk();
    let reference = node
        .named_children(&mut cursor)
        .find(|c| c.kind() == "object_reference")?;
    let name = unquote(&node_text(src, reference.child_by_field_name("name")?));
    Some(match reference.child_by_field_name("schema") {
        Some(schema) => format!("{}.{name}", unquote(&node_text(src, schema))),
        None => name,
    })
}

fn unquote(identifier: &str) -> String {
    if identifier.len() >= 2 && identifier.starts_with('"') && identifier.ends_with('"') {
        identifier[1..identifier.len() - 1].replace("\"\"", "\"")
    } else {
        identifier.to_string()
    }
}
