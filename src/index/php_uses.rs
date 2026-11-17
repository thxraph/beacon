//! Imports and uses of a PHP file, from the blob alone (decision 0041). Every class, function
//! and constant name is resolved here, by PHP's rules, against the file's `namespace` and its
//! `use` statements, into a fully qualified specifier: `App\Models\User` for a class-like,
//! `function App\Support\format` and `const App\LIMIT` for a function and a constant, and
//! `function App\Http\count|count` for an unqualified function or constant inside a namespace,
//! which PHP looks up in that namespace and then in the global one. `require` and `include`
//! of a literal path give an import edge only (`./x.php` for `__DIR__ . '/x.php'`). What the
//! file declares (class-likes, functions, constants) is listed as exports with no specifier,
//! named by the same fully qualified form, for the resolver's map of declared names.

use super::php;
use super::uses::{Binding, Export, Use, Uses};
use super::{Extracted, Symbol, node_text};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

/// What a name stands for: PHP keeps classes, functions and constants apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Space {
    Class,
    Function,
    Const,
}

/// Nodes whose text holds no name to read (a namespace's name is read from its statement).
const SKIPPED: [&str; 17] = [
    "namespace_name",
    "comment",
    "string",
    "encapsed_string",
    "heredoc",
    "nowdoc",
    "shell_command_expression",
    "variable_name",
    "text",
    "text_interpolation",
    "php_tag",
    "primitive_type",
    "relative_scope",
    "integer",
    "float",
    "boolean",
    "null",
];

/// Nodes whose name children are class-likes.
const CLASS_HOLDERS: [&str; 7] = [
    "named_type",
    "base_clause",
    "class_interface_clause",
    "attribute",
    "use_declaration",
    "use_instead_of_clause",
    "object_creation_expression",
];

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let (symbols, nodes) = php::symbols(tree, src);
    let mut w = Walk {
        src,
        symbols: &symbols,
        owners: nodes
            .iter()
            .enumerate()
            .map(|(k, &id)| (id, k as u32))
            .collect(),
        ns: String::new(),
        imported: HashMap::new(),
        uses: Uses::default(),
        imports: Vec::new(),
        edges: HashSet::new(),
        bound: HashSet::new(),
        declared: HashSet::new(),
        refs: Vec::new(),
    };
    w.walk(tree.root_node());
    let mut refs = std::mem::take(&mut w.refs);
    refs.sort();
    refs.dedup();
    let mut uses = std::mem::take(&mut w.uses);
    uses.uses = refs;
    let imports = std::mem::take(&mut w.imports);
    Extracted {
        symbols,
        imports,
        uses,
    }
}

struct Walk<'s> {
    src: &'s [u8],
    symbols: &'s [Symbol],
    /// A symbol's node id to its position.
    owners: HashMap<usize, u32>,
    /// The current namespace, `""` for the global one.
    ns: String,
    /// The current namespace's `use` imports: per space, alias to fully qualified name.
    imported: HashMap<(Space, String), String>,
    uses: Uses,
    imports: Vec<String>,
    /// `imports`, to add each once without a scan.
    edges: HashSet<String>,
    /// The local names bindings were made for: the first one of a name wins.
    bound: HashSet<String>,
    /// The export names written, each once.
    declared: HashSet<String>,
    refs: Vec<Use>,
}

fn is_name(node: Node) -> bool {
    matches!(node.kind(), "name" | "qualified_name" | "relative_name")
}

/// `ns\name`, or `name` in the global namespace.
fn join(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}\\{name}")
    }
}

/// The specifier of the fully qualified name `fqn` in `space`.
fn spec_of(space: Space, fqn: &str) -> String {
    match space {
        Space::Class => fqn.to_string(),
        Space::Function => format!("function {fqn}"),
        Space::Const => format!("const {fqn}"),
    }
}

/// The last segment of a qualified name.
fn last(fqn: &str) -> &str {
    fqn.rsplit('\\').next().unwrap_or(fqn)
}

/// A node's text without whitespace: a name as PHP reads it.
fn written(src: &[u8], node: Node) -> String {
    node_text(src, node)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The text of a string literal without interpolation, else `None`.
fn literal(src: &[u8], node: Node) -> Option<String> {
    if !matches!(node.kind(), "string" | "encapsed_string") {
        return None;
    }
    let mut out = String::new();
    let mut c = node.walk();
    for part in node.named_children(&mut c) {
        if part.kind() != "string_content" {
            return None;
        }
        out.push_str(&node_text(src, part));
    }
    Some(out)
}

/// How many folders above the file's own an expression names: `__DIR__` is 0, `__FILE__` is
/// -1 (the file), `dirname(x, n)` is `x`'s plus `n` (1 without it). `None` for anything else.
fn depth(src: &[u8], node: Node) -> Option<i64> {
    match node.kind() {
        "name" => match node_text(src, node).as_str() {
            "__DIR__" => Some(0),
            "__FILE__" => Some(-1),
            _ => None,
        },
        "parenthesized_expression" => depth(src, node.named_child(0)?),
        "function_call_expression" => {
            let f = node.child_by_field_name("function")?;
            if !node_text(src, f).eq_ignore_ascii_case("dirname") {
                return None;
            }
            let args = node.child_by_field_name("arguments")?;
            let mut c = args.walk();
            let values: Vec<Node> = args
                .named_children(&mut c)
                .filter(|a| a.kind() == "argument")
                .filter_map(|a| a.named_child((a.named_child_count() as u32).checked_sub(1)?))
                .collect();
            let levels = match values.get(1) {
                Some(n) if n.kind() == "integer" => node_text(src, *n).parse::<i64>().ok()?,
                Some(_) => return None,
                None => 1,
            };
            Some(depth(src, *values.first()?)? + levels)
        }
        _ => None,
    }
}

/// The path an `include` or `require` names when it is a literal: as written (`lib/x.php`), or
/// from the file's folder for `__DIR__ . '/x.php'` and `dirname(…) . '/x.php'` (`./x.php`,
/// `../x.php`). `None` for a dynamic or absolute path.
fn include_path(src: &[u8], node: Node) -> Option<String> {
    let mut n = node;
    while n.kind() == "parenthesized_expression" {
        n = n.named_child(0)?;
    }
    if let Some(s) = literal(src, n) {
        let plain = !s.is_empty()
            && !s.starts_with('/')
            && !s.contains(':')
            && (s.contains('/') || s.contains('.'));
        return plain.then_some(s);
    }
    if n.kind() != "binary_expression"
        || n.child_by_field_name("operator").map(|o| o.kind()) != Some(".")
    {
        return None;
    }
    let up = depth(src, n.child_by_field_name("left")?)?;
    let rest = literal(src, n.child_by_field_name("right")?)?;
    if up < 0 || !rest.starts_with('/') {
        return None;
    }
    let mut segs: Vec<&str> = vec![".."; up as usize];
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." if segs.last().is_some_and(|s| *s != "..") => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    if segs.is_empty() {
        return None;
    }
    let path = segs.join("/");
    Some(if path.starts_with("..") {
        path
    } else {
        format!("./{path}")
    })
}

impl Walk<'_> {
    fn edge(&mut self, spec: &str) {
        if self.edges.insert(spec.to_string()) {
            self.imports.push(spec.to_string());
        }
    }

    /// A binding of `local` to `spec` (once per local name: the first wins) with its edge.
    fn bind(&mut self, local: &str, imported: &str, spec: &str) {
        self.edge(spec);
        if self.bound.insert(local.to_string()) {
            self.uses.bindings.push(Binding {
                local: local.to_string(),
                imported: imported.to_string(),
                spec: spec.to_string(),
                owner: None,
            });
        }
    }

    /// A declaration of the file, under its specifier.
    fn declare(&mut self, spec: String, name: &str) {
        if self.declared.insert(spec.clone()) {
            self.uses.exports.push(Export {
                name: spec,
                target: name.to_string(),
                spec: None,
            });
        }
    }

    /// The walk, in source order with its own stack; each node carries the symbol it is in.
    fn walk(&mut self, root: Node) {
        let mut stack: Vec<(Node, Option<u32>)> = vec![(root, None)];
        while let Some((node, mut owner)) = stack.pop() {
            if let Some(&k) = self.owners.get(&node.id()) {
                owner = Some(k);
                self.declaration(k);
            }
            let kind = node.kind();
            if SKIPPED.contains(&kind) {
                continue;
            }
            // Children to walk, in source order; `None`: every named child but a declared name.
            let mut next: Option<Vec<Node>> = None;
            match kind {
                "namespace_definition" => {
                    self.ns = node
                        .child_by_field_name("name")
                        .map(|n| written(self.src, n))
                        .unwrap_or_default()
                        .trim_start_matches('\\')
                        .to_string();
                    self.imported.clear();
                    next = Some(node.child_by_field_name("body").into_iter().collect());
                }
                "namespace_use_declaration" => {
                    self.use_declaration(node);
                    continue;
                }
                "include_expression"
                | "include_once_expression"
                | "require_expression"
                | "require_once_expression" => {
                    if let Some(path) = node.named_child(0).and_then(|e| include_path(self.src, e))
                    {
                        self.edge(&path);
                        continue;
                    }
                }
                "function_call_expression" => {
                    if let Some(f) = node.child_by_field_name("function")
                        && is_name(f)
                    {
                        self.reference(f, Space::Function, owner, None);
                        if written(self.src, f).eq_ignore_ascii_case("define") {
                            self.define(node);
                        }
                        next = Some(node.child_by_field_name("arguments").into_iter().collect());
                    }
                }
                "scoped_call_expression" | "scoped_property_access_expression" => {
                    if let Some(scope) = node.child_by_field_name("scope") {
                        let member = node
                            .child_by_field_name("name")
                            .filter(|n| n.kind() == "name" && kind == "scoped_call_expression")
                            .map(|n| node_text(self.src, n));
                        let mut rest = Vec::new();
                        if is_name(scope) {
                            self.reference(scope, Space::Class, owner, member);
                        } else {
                            rest.push(scope);
                        }
                        rest.extend(node.child_by_field_name("arguments"));
                        next = Some(rest);
                    }
                }
                "class_constant_access_expression" => {
                    let mut c = node.walk();
                    let parts: Vec<Node> = node.named_children(&mut c).collect();
                    if let [scope, member, ..] = parts.as_slice() {
                        if is_name(*scope) {
                            let member = node_text(self.src, *member);
                            let member = (member != "class").then_some(member);
                            self.reference(*scope, Space::Class, owner, member);
                            next = Some(Vec::new());
                        } else {
                            next = Some(vec![*scope]);
                        }
                    }
                }
                "binary_expression"
                    if node.child_by_field_name("operator").map(|o| o.kind())
                        == Some("instanceof") =>
                {
                    let mut rest: Vec<Node> =
                        node.child_by_field_name("left").into_iter().collect();
                    match node.child_by_field_name("right") {
                        Some(r) if is_name(r) => self.reference(r, Space::Class, owner, None),
                        Some(r) => rest.push(r),
                        None => {}
                    }
                    next = Some(rest);
                }
                "const_element" => {
                    // The first child is the constant declared; one outside a class is the file's.
                    let mut c = node.walk();
                    let mut parts = node.named_children(&mut c);
                    if let Some(name) = parts.next().filter(|n| n.kind() == "name") {
                        let in_class = node.parent().and_then(|d| d.parent()).is_some_and(|b| {
                            matches!(b.kind(), "declaration_list" | "enum_declaration_list")
                        });
                        if !in_class {
                            let name = node_text(self.src, name);
                            self.declare(spec_of(Space::Const, &join(&self.ns, &name)), &name);
                        }
                    }
                    next = Some(parts.collect());
                }
                // A trait's method renamed (`B::bar as baz`): only the class is a name to read.
                "use_as_clause" => {
                    let mut c = node.walk();
                    next = Some(
                        node.named_children(&mut c)
                            .filter(|n| n.kind() == "class_constant_access_expression")
                            .collect(),
                    );
                }
                "named_label_statement" | "goto_statement" => continue,
                _ if CLASS_HOLDERS.contains(&kind) => {
                    let mut rest = Vec::new();
                    let mut c = node.walk();
                    for (i, child) in node.children(&mut c).enumerate() {
                        if !child.is_named() || node.field_name_for_child(i as u32) == Some("name")
                        {
                            continue;
                        }
                        if is_name(child) {
                            self.reference(child, Space::Class, owner, None);
                        } else {
                            rest.push(child);
                        }
                    }
                    next = Some(rest);
                }
                "name" | "qualified_name" | "relative_name" => {
                    // A name in an expression: a constant.
                    self.reference(node, Space::Const, owner, None);
                    continue;
                }
                _ => {}
            }
            let children = match next {
                Some(list) => list,
                None => {
                    let error = kind == "ERROR";
                    let mut c = node.walk();
                    let mut list = Vec::new();
                    for (i, child) in node.children(&mut c).enumerate() {
                        let field = node.field_name_for_child(i as u32);
                        if child.is_named()
                            && !matches!(field, Some("name" | "alias"))
                            && !(error && is_name(child))
                        {
                            list.push(child);
                        }
                    }
                    list
                }
            };
            stack.extend(children.into_iter().rev().map(|c| (c, owner)));
        }
    }

    /// A top-level class-like or function: the file declares it in the current namespace.
    fn declaration(&mut self, k: u32) {
        let symbols = self.symbols;
        let s = &symbols[k as usize];
        if s.parent.is_some() || s.kind == "method" {
            return;
        }
        let space = if s.kind == "function" {
            Space::Function
        } else {
            Space::Class
        };
        self.declare(spec_of(space, &join(&self.ns, &s.name)), &s.name);
    }

    /// `define('NAME', …)` with a literal name: a constant of the file, never relative to the
    /// namespace.
    fn define(&mut self, call: Node) {
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let first = args
            .named_child(0)
            .filter(|a| a.kind() == "argument")
            .and_then(|a| a.named_child((a.named_child_count() as u32).checked_sub(1)?));
        if let Some(name) = first.and_then(|n| literal(self.src, n)) {
            let name = name.trim_start_matches('\\');
            if !name.is_empty() && !name.contains(char::is_whitespace) {
                self.declare(spec_of(Space::Const, name), last(name));
            }
        }
    }

    /// A `use` statement: a binding per name, in the current namespace's imports.
    fn use_declaration(&mut self, node: Node) {
        let space_of = |n: Node| match n.child_by_field_name("type").map(|t| t.kind()) {
            Some("function") => Some(Space::Function),
            Some("const") => Some(Space::Const),
            _ => None,
        };
        let default = space_of(node).unwrap_or(Space::Class);
        let mut c = node.walk();
        let prefix = node
            .named_children(&mut c)
            .find(|n| n.kind() == "namespace_name")
            .map(|n| written(self.src, n));
        let clauses: Vec<Node> = match node.child_by_field_name("body") {
            Some(group) => {
                let mut c = group.walk();
                group.named_children(&mut c).collect()
            }
            None => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
        };
        for clause in clauses {
            if clause.kind() != "namespace_use_clause" {
                continue;
            }
            let mut c = clause.walk();
            let Some(name) = clause.named_children(&mut c).find(|n| is_name(*n)) else {
                continue;
            };
            let name = written(self.src, name);
            let name = name.trim_start_matches('\\');
            let fqn = match &prefix {
                Some(p) => format!("{}\\{name}", p.trim_start_matches('\\')),
                None => name.to_string(),
            };
            if fqn.is_empty() {
                continue;
            }
            let space = space_of(clause).unwrap_or(default);
            let alias = clause
                .child_by_field_name("alias")
                .map(|a| node_text(self.src, a))
                .unwrap_or_else(|| last(&fqn).to_string());
            self.bind(&alias, last(&fqn), &spec_of(space, &fqn));
            self.imported.insert((space, alias), fqn);
        }
    }

    /// The name at `node`, written in `space`, used by `owner` (with `member` for `X::m`): a
    /// use of it as written, and a binding of that text unless a `use` statement made one.
    fn reference(&mut self, node: Node, space: Space, owner: Option<u32>, member: Option<String>) {
        let w = written(self.src, node);
        let lower = w.to_ascii_lowercase();
        let special = match space {
            Space::Class => matches!(lower.as_str(), "self" | "static" | "parent"),
            Space::Const => {
                matches!(lower.as_str(), "true" | "false" | "null")
                    || (w.len() > 4 && w.starts_with("__") && w.ends_with("__"))
            }
            Space::Function => false,
        };
        if w.is_empty() || w == "\\" || special {
            return;
        }
        let spec = if let Some(full) = w.strip_prefix('\\') {
            spec_of(space, full)
        } else if lower.starts_with("namespace\\") {
            spec_of(space, &join(&self.ns, &w["namespace\\".len()..]))
        } else if let Some((head, rest)) = w.split_once('\\') {
            // A qualified name's first segment goes through the class imports, for every space.
            match self.imported.get(&(Space::Class, head.to_string())) {
                Some(full) => spec_of(space, &format!("{full}\\{rest}")),
                None => spec_of(space, &join(&self.ns, &w)),
            }
        } else if self.imported.contains_key(&(space, w.clone())) {
            // Bound by its `use` statement.
            String::new()
        } else {
            match space {
                Space::Class => join(&self.ns, &w),
                // Looked up in the namespace, then in the global one.
                _ if self.ns.is_empty() => spec_of(space, &w),
                _ => format!("{}|{w}", spec_of(space, &join(&self.ns, &w))),
            }
        };
        if !spec.is_empty() {
            self.bind(&w, last(&w), &spec);
        }
        self.refs.push(Use {
            owner,
            name: w,
            member,
        });
    }
}
