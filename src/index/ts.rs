//! Symbols and import specifiers for TypeScript, TSX and JavaScript.

use super::uses::{BASE, Binding, Export, SUPER, Use, Uses};
use super::{Extracted, Symbol, first_line, node_text, tidy};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree, TreeCursor};

/// The format of the rows the indexer writes for TypeScript, TSX and JavaScript contents,
/// recorded per language in `index.db` (decision 0067): raise it by one with any change to
/// them, and pin the new digest in `tests/it/extractor_safety.rs` (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 3;

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let statements = statements(tree.root_node());
    let mut out = Out::default();
    top_level(&statements, src, &mut out);
    let mut imports_found = Vec::new();
    let mut declarators = Vec::new();
    let mut destructured = Vec::new();
    imports(
        tree.root_node(),
        src,
        &out.owners,
        &mut imports_found,
        &mut declarators,
        &mut destructured,
    );
    // Each specifier once, where first written (decision 0041): two `require('./x')` had been
    // two import edges.
    let mut seen: HashSet<String> = HashSet::with_capacity(imports_found.len());
    imports_found.retain(|s| seen.insert(s.clone()));
    let mut uses = Uses::default();
    for st in &statements {
        if st.kind() == "import_statement" {
            bindings(*st, src, &mut uses.bindings);
        }
    }
    let first = uses.bindings.len();
    let mut skip = HashSet::new();
    let mut dynamic = all_dynamic(&declarators, &destructured, &skip, src, &mut uses.bindings);
    let (mut found, mut shadowed) = references(
        tree.root_node(),
        &statements,
        src,
        &out,
        &uses.bindings,
        &dynamic,
    );
    // A pattern destructured from a name a local declaration hides where it is written (a
    // parameter named as the namespace) is a plain local pattern: the extraction is done again
    // without it, which only such a file pays (audit 51, 1e). Dropping one can expose another
    // (one destructured from a name the dropped one declared), so it is done again while a pass
    // reports patterns newly shadowed; each drops at least one of the file's patterns (audit
    // 51, 2-1).
    while !shadowed.is_empty() && skip.len() < destructured.len() {
        skip.extend(shadowed);
        uses.bindings.truncate(first);
        dynamic = all_dynamic(&declarators, &destructured, &skip, src, &mut uses.bindings);
        (found, shadowed) = references(
            tree.root_node(),
            &statements,
            src,
            &out,
            &uses.bindings,
            &dynamic,
        );
    }
    uses.uses = found;
    // The first binding of each local name that applies to the whole file.
    let by_local: HashMap<&str, &Binding> = uses
        .bindings
        .iter()
        .rev()
        .filter(|b| b.owner.is_none())
        .map(|b| (b.local.as_str(), b))
        .collect();
    for st in &statements {
        if st.kind() == "export_statement" {
            exports(*st, src, &by_local, &mut uses.exports);
        }
    }
    Extracted {
        symbols: out.symbols,
        imports: imports_found,
        uses,
    }
}

/// The symbols found so far, and for each the node whose text belongs to it.
#[derive(Default)]
struct Out {
    symbols: Vec<Symbol>,
    /// Node id to the symbol's position in `symbols`.
    owners: HashMap<usize, u32>,
    /// The positions of the static methods.
    statics: HashSet<u32>,
}

impl Out {
    fn push(&mut self, node: Node, s: Symbol) {
        self.owners.insert(node.id(), self.symbols.len() as u32);
        self.symbols.push(s);
    }
}

/// The symbols of the program's statements.
fn top_level(statements: &[Node], src: &[u8], out: &mut Out) {
    for &child in statements {
        if child.kind() == "export_statement" {
            if let Some(decl) = child.child_by_field_name("declaration") {
                let first = out.symbols.len();
                declaration(decl, child, true, src, out);
                // `@D export class C`: the decorators sit in the export statement but are the
                // class's, as its lines are.
                if out.symbols.len() > first {
                    let mut cursor = child.walk();
                    for d in child.children_by_field_name("decorator", &mut cursor) {
                        out.owners.insert(d.id(), first as u32);
                    }
                }
            } else if let Some(value) = child.child_by_field_name("value") {
                default_export(value, child, src, out);
            }
        } else {
            declaration(child, child, false, src, out);
        }
    }
}

/// `export default function …` or `export default class …` given as an expression.
fn default_export(value: Node, outer: Node, src: &[u8], out: &mut Out) {
    let name = || {
        value
            .child_by_field_name("name")
            .map_or("default".to_string(), |n| node_text(src, n))
    };
    match value.kind() {
        "function_expression" | "generator_function" => {
            out.push(
                value,
                with_body("function", name(), value, outer, true, src),
            );
        }
        "class" => class(name(), value, outer, true, src, out),
        _ => {}
    }
}

/// One declaration; `outer` is the statement that holds it (the export, if any).
fn declaration(decl: Node, outer: Node, exported: bool, src: &[u8], out: &mut Out) {
    let name = |d: Node| d.child_by_field_name("name").map(|n| node_text(src, n));
    match decl.kind() {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(n) = name(decl) {
                out.push(decl, with_body("function", n, decl, outer, exported, src));
            }
        }
        "class_declaration" | "abstract_class_declaration" => {
            if let Some(n) = name(decl) {
                class(n, decl, outer, exported, src, out);
            }
        }
        "interface_declaration" => {
            if let Some(n) = name(decl) {
                out.push(decl, with_body("interface", n, decl, outer, exported, src));
            }
        }
        "enum_declaration" => {
            if let Some(n) = name(decl) {
                out.push(decl, with_body("enum", n, decl, outer, exported, src));
            }
        }
        "type_alias_declaration" => {
            if let Some(n) = name(decl) {
                out.push(decl, first_line_symbol("type", n, outer, exported, src));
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
                        "arrow_function" | "function_expression" | "generator_function"
                    )
                });
                let kind = if is_function { "function" } else { "const" };
                out.push(
                    d,
                    first_line_symbol(kind, node_text(src, n), outer, exported, src),
                );
            }
        }
        _ => {}
    }
}

/// The class and its methods, getters, setters and constructor.
fn class(name: String, decl: Node, outer: Node, exported: bool, src: &[u8], out: &mut Out) {
    out.push(
        decl,
        with_body("class", name.clone(), decl, outer, exported, src),
    );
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
            if is_static(member) {
                out.statics.insert(out.symbols.len() as u32);
            }
            out.push(member, s);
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
            .map(tidy);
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
        .map(|l| tidy(l.trim_start_matches('/')))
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
/// `import()` or `require()`; and each variable declarator whose value is a dynamic import or
/// `require` of a string (`dynamic_spec`), with its specifier and the innermost symbol of
/// `owners` holding it (not counting the declarator's own symbol); and in `destructured` each
/// object pattern destructured from a plain name (`const { a } = ns`), with that name in place
/// of a specifier.
fn imports<'t>(
    root: Node<'t>,
    src: &[u8],
    owners: &HashMap<usize, u32>,
    out: &mut Vec<String>,
    declarators: &mut Vec<Declarator<'t>>,
    destructured: &mut Vec<Declarator<'t>>,
) {
    // (depth, owner) of the symbols the walk is inside.
    let mut stack: Vec<(usize, u32)> = Vec::new();
    let mut depth = 0usize;
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            stack.pop();
        }
        match node.kind() {
            "import_statement" | "export_statement" => {
                if let Some(s) = node.child_by_field_name("source") {
                    push_string(s, src, out);
                }
            }
            "call_expression" => {
                if let Some((spec, _)) = import_call(node, src) {
                    out.push(spec);
                }
            }
            "variable_declarator" => {
                let owner = stack.last().map(|(_, o)| *o);
                if let Some(value) = node.child_by_field_name("value") {
                    if let Some(spec) = dynamic_spec(value, src) {
                        declarators.push((node, spec, owner));
                    } else if value.kind() == "identifier"
                        && node
                            .child_by_field_name("name")
                            .is_some_and(|n| n.kind() == "object_pattern")
                    {
                        destructured.push((node, node_text(src, value), owner));
                    }
                }
            }
            _ => {}
        }
        if let Some(&o) = owners.get(&node.id()) {
            stack.push((depth, o));
        }
        if cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
            depth -= 1;
        }
    }
}

/// A variable declarator whose value is a dynamic import or `require`, its specifier, and the
/// symbol it is declared in.
type Declarator<'t> = (Node<'t>, String, Option<u32>);

fn push_string(node: Node, src: &[u8], out: &mut Vec<String>) {
    if let Some(s) = string_value(node, src) {
        out.push(s);
    }
}

/// The text inside a string literal's quotes.
fn string_value(node: Node, src: &[u8]) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let text = node_text(src, node);
    // By character: a string with no closing quote ends in whatever was typed.
    let mut chars = text.chars();
    if let (Some(open), Some(close)) = (chars.next(), chars.next_back())
        && close == open
    {
        return Some(chars.as_str().to_string());
    }
    None
}

/// The program's statements in source order, those inside a top-level error node (at any
/// depth) included. A cursor walk: error nodes can nest deeper than a thread's stack.
fn statements(root: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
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
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// An import or export name: an identifier, or a string literal's text.
fn name_text(node: Node, src: &[u8]) -> Option<String> {
    match node.kind() {
        "string" => string_value(node, src),
        _ => Some(node_text(src, node)),
    }
}

/// The bindings of one `import` statement with a source; `import x = require(…)` has none.
fn bindings(st: Node, src: &[u8], out: &mut Vec<Binding>) {
    let Some(spec) = st
        .child_by_field_name("source")
        .and_then(|s| string_value(s, src))
    else {
        return;
    };
    let mut push = |local: String, imported: &str| {
        out.push(Binding {
            local,
            imported: imported.to_string(),
            spec: spec.clone(),
            owner: None,
        })
    };
    let mut cursor = st.walk();
    for clause in st.named_children(&mut cursor) {
        if clause.kind() != "import_clause" {
            continue;
        }
        let mut cursor = clause.walk();
        for c in clause.named_children(&mut cursor) {
            match c.kind() {
                "identifier" => push(node_text(src, c), "default"),
                "namespace_import" => {
                    if let Some(id) = c.named_child(0) {
                        push(node_text(src, id), "*");
                    }
                }
                "named_imports" => {
                    let mut cursor = c.walk();
                    for s in c.named_children(&mut cursor) {
                        let Some(name) = s
                            .child_by_field_name("name")
                            .and_then(|n| name_text(n, src))
                        else {
                            continue;
                        };
                        let local = s
                            .child_by_field_name("alias")
                            .map_or(name.clone(), |a| node_text(src, a));
                        push(local, &name);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The rows of one `export` statement that is not a plain declaration.
fn exports(st: Node, src: &[u8], bindings: &HashMap<&str, &Binding>, out: &mut Vec<Export>) {
    let (mut is_default, mut star) = (false, false);
    let mut cursor = st.walk();
    for c in st.children(&mut cursor) {
        match c.kind() {
            "default" => is_default = true,
            "*" => star = true,
            _ => {}
        }
    }
    let specifiers = |clause: Node| -> Vec<(String, String)> {
        let mut cursor = clause.walk();
        clause
            .named_children(&mut cursor)
            .filter_map(|s| {
                let name = name_text(s.child_by_field_name("name")?, src)?;
                let alias = match s.child_by_field_name("alias") {
                    Some(a) => name_text(a, src)?,
                    None => name.clone(),
                };
                Some((alias, name))
            })
            .collect()
    };
    let mut cursor = st.walk();
    let children: Vec<Node> = st.named_children(&mut cursor).collect();
    if let Some(spec) = st
        .child_by_field_name("source")
        .and_then(|s| string_value(s, src))
    {
        let mut named = false;
        for c in &children {
            match c.kind() {
                "export_clause" => {
                    named = true;
                    for (name, target) in specifiers(*c) {
                        out.push(Export {
                            name,
                            target,
                            spec: Some(spec.clone()),
                        });
                    }
                }
                "namespace_export" => {
                    named = true;
                    if let Some(name) = c.named_child(0).and_then(|n| name_text(n, src)) {
                        out.push(Export {
                            name,
                            target: "*".to_string(),
                            spec: Some(spec.clone()),
                        });
                    }
                }
                _ => {}
            }
        }
        if star && !named {
            out.push(Export {
                name: "*".to_string(),
                target: "*".to_string(),
                spec: Some(spec),
            });
        }
        return;
    }
    // A local name stands for its import binding when it is one.
    let local = |name: String, target: String| match bindings.get(target.as_str()) {
        Some(b) => Export {
            name,
            target: b.imported.clone(),
            spec: Some(b.spec.clone()),
        },
        None => Export {
            name,
            target,
            spec: None,
        },
    };
    for c in &children {
        if c.kind() == "export_clause" {
            for (name, target) in specifiers(*c) {
                out.push(local(name, target));
            }
        }
    }
    if !is_default {
        return;
    }
    if let Some(decl) = st.child_by_field_name("declaration") {
        if let Some(n) = decl.child_by_field_name("name") {
            out.push(Export {
                name: "default".to_string(),
                target: node_text(src, n),
                spec: None,
            });
        }
    } else if let Some(v) = st
        .child_by_field_name("value")
        .filter(|v| v.kind() == "identifier")
    {
        out.push(local("default".to_string(), node_text(src, v)));
    }
}

/// For each symbol (and for the file, owner `None`), the import bindings and top-level symbols
/// of the file it refers to, each (owner, name, member) once, sorted. A reference belongs to the
/// innermost symbol holding it; a name declared in a scope (a function, a block, a class) hides
/// the outer one in that scope only (decision 0082). A binding no reference names is a use of
/// its own (`unused_bindings`).
fn references(
    root: Node,
    statements: &[Node],
    src: &[u8],
    out: &Out,
    bindings: &[Binding],
    dynamic: &Dynamic,
) -> (Vec<Use>, HashSet<usize>) {
    // Name to whether it is a namespace binding: for the whole file, and per symbol for the
    // bindings declared inside it, which win there.
    let mut wanted: HashMap<String, bool> = out
        .symbols
        .iter()
        .filter(|s| s.parent.is_none())
        .map(|s| (s.name.clone(), false))
        .collect();
    // The first top-level symbol of each name, which a name that is no binding stands for.
    let mut first: HashMap<&str, u32> = HashMap::new();
    for (k, sym) in out.symbols.iter().enumerate() {
        if sym.parent.is_none() {
            first.entry(sym.name.as_str()).or_insert(k as u32);
        }
    }
    let file_bound: HashSet<&str> = bindings
        .iter()
        .filter(|b| b.owner.is_none())
        .map(|b| b.local.as_str())
        .collect();
    let mut owned: HashMap<(u32, &str), bool> = HashMap::new();
    for b in bindings {
        match b.owner {
            None => wanted.insert(b.local.clone(), b.imported == "*"),
            Some(o) => owned.insert((o, b.local.as_str()), b.imported == "*"),
        };
    }
    if wanted.is_empty() && owned.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    // The methods each stored class declares, each with whether it is static, by the class's
    // position (they follow it), and the first class of each name (decision 0051).
    let mut methods: HashMap<u32, HashSet<(&str, bool)>> = HashMap::new();
    let mut classes: HashMap<&str, u32> = HashMap::new();
    let mut class_at: Option<u32> = None;
    for (k, s) in out.symbols.iter().enumerate() {
        match (&s.parent, s.kind) {
            (None, "class") => {
                class_at = Some(k as u32);
                classes.entry(s.name.as_str()).or_insert(k as u32);
            }
            (None, _) => class_at = None,
            (Some(_), "method") => {
                if let Some(c) = class_at {
                    let is_static = out.statics.contains(&(k as u32));
                    methods
                        .entry(c)
                        .or_default()
                        .insert((s.name.as_str(), is_static));
                }
            }
            _ => {}
        }
    }
    // Per stored class, by position, the base it extends when the file knows it, and the names
    // of its members (decision 0078).
    let heirs: HashMap<u32, Heir> = stored_classes(statements, out)
        .map(|(k, class)| {
            let base = known_base(class, src, |name, whole| {
                if whole {
                    wanted.get(name) == Some(&false)
                } else {
                    file_bound.contains(name)
                }
            });
            (k, Heir::of(class, base, src))
        })
        .collect();
    // A member `m` of the class at `k` that it may inherit: it has a base the file knows and
    // declares no member of that name (a method of either kind, a field, an abstract method),
    // and `m` is not `#private`.
    let inherits = |k: u32, m: &str| {
        !m.starts_with('#')
            && heirs
                .get(&k)
                .is_some_and(|h| h.base.is_some() && !h.own.contains(m))
    };
    // Each use with the scope it is written in.
    let mut found: Vec<(Use, u32)> = Vec::new();
    // Members of a class through `this` and `super`, and the bases of classes: no name a symbol
    // declares hides them.
    let mut members: Vec<Use> = heirs
        .iter()
        .filter_map(|(&k, h)| {
            Some(Use {
                owner: Some(k),
                name: h.base.clone()?,
                member: Some(format!("{BASE}0")),
            })
        })
        .collect();
    // The scopes the walk opened, by position: each one's enclosing scope (the file's, 0, its
    // own); and the names declared in each scope that declares any, which hide a binding or a
    // top-level symbol of that name in it and in the scopes inside it (decision 0082).
    let mut parents: Vec<u32> = vec![0];
    let mut declared: HashMap<u32, HashSet<String>> = HashMap::new();
    // (depth, position, kind) of the scopes the walk is inside; none: the file.
    let mut scope_at: Vec<(usize, u32, Scope)> = Vec::new();
    // The declarators destructuring a namespace binding (`Dynamic::through`), with the name it
    // destructures and the scope it is written in.
    let mut patterns: Vec<(usize, &str, u32)> = Vec::new();
    // The declarators of `var` declarations, whose names their function declares.
    let mut vars: HashSet<usize> = HashSet::new();
    // Declaration names, not references.
    let mut skip: HashSet<usize> = HashSet::new();
    // (depth, owner) of the symbols the walk is inside.
    let mut stack: Vec<(usize, u32)> = Vec::new();
    // (depth, what `this` is) from each function, class, class member, decorator and computed
    // key of a class member the walk is inside; an arrow function keeps the outer one.
    let mut this_at: Vec<(usize, This)> = Vec::new();
    let mut cursor = root.walk();
    let mut depth = 0usize;
    loop {
        let node = cursor.node();
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            stack.pop();
        }
        while this_at.last().is_some_and(|t| t.0 >= depth) {
            this_at.pop();
        }
        while scope_at.last().is_some_and(|s| s.0 >= depth) {
            scope_at.pop();
        }
        let outer = scope_at.last().map_or(0, |s| s.1);
        if let Some(kind) = scope_of(node) {
            scope_at.push((depth, parents.len() as u32, kind));
            parents.push(outer);
        }
        let scope = scope_at.last().map_or(0, |s| s.1);
        // The innermost scope of a kind, else the file's.
        let nearest = |kind: Scope| {
            scope_at
                .iter()
                .rev()
                .find(|s| s.2 == kind)
                .map_or(0, |s| s.1)
        };
        let is_owner = match out.owners.get(&node.id()) {
            Some(&o) => {
                stack.push((depth, o));
                true
            }
            None => false,
        };
        let owner = stack.last().map(|(_, o)| *o);
        let last = this_at.last().copied();
        let this = match node.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "decorator" => Some(This::Fresh),
            "class_declaration" | "abstract_class_declaration" | "class" => {
                let class = out
                    .owners
                    .get(&node.id())
                    .copied()
                    .filter(|&o| out.symbols[o as usize].kind == "class");
                Some(This::Class(class))
            }
            // A class's members sit two levels below it, in its body.
            "method_definition" | "public_field_definition" | "class_static_block" => match last {
                Some((d, This::Class(class))) if d + 2 == depth => Some(match class {
                    Some(class) => This::Member(class, is_static(node)),
                    None => This::Fresh,
                }),
                // A method of an object literal.
                _ if node.kind() == "method_definition" => Some(This::Fresh),
                _ => None,
            },
            // A class member's computed key (an object literal's sees the outer `this`).
            "computed_property_name" if matches!(last, Some((d, This::Member(..))) if d + 1 == depth) => {
                Some(This::Fresh)
            }
            _ => None,
        };
        if let Some(this) = this {
            this_at.push((depth, this));
        }
        let mut descend = true;
        match node.kind() {
            "import_statement" | "export_clause" | "comment" | "string" => descend = false,
            // `export default name` and `export = name`.
            "export_statement" => {
                let mut cursor = node.walk();
                for c in node.named_children(&mut cursor) {
                    if c.kind() == "identifier" {
                        skip.insert(c.id());
                    }
                }
            }
            // A lowercase tag is an HTML element.
            "jsx_opening_element" | "jsx_closing_element" | "jsx_self_closing_element" => {
                if let Some(n) = node
                    .child_by_field_name("name")
                    .filter(|n| n.kind() == "identifier")
                    && src[n.start_byte()].is_ascii_lowercase()
                {
                    skip.insert(n.id());
                }
            }
            "nested_type_identifier" => {
                if let Some(n) = node.child_by_field_name("name") {
                    skip.insert(n.id());
                }
            }
            "identifier" | "type_identifier" | "shorthand_property_identifier" => {
                if !skip.contains(&node.id()) {
                    let name = node_text(src, node);
                    let hit = owner
                        .and_then(|o| owned.get(&(o, name.as_str())))
                        .or_else(|| wanted.get(&name));
                    if let Some(&namespace) = hit {
                        let member = if namespace {
                            member_of(node, src)
                        } else {
                            None
                        };
                        // `C.m`, `C` a class of the file that declares a static method `m`, or
                        // `C.m()` of a member `C` may inherit (decision 0078): also a use of
                        // `C.m`.
                        let bound = owner.is_some_and(|o| owned.contains_key(&(o, name.as_str())))
                            || file_bound.contains(name.as_str());
                        if !namespace
                            && !bound
                            && let Some(&c) = classes.get(name.as_str())
                            && let Some(m) = member_read(&mut cursor, src)
                            && (methods
                                .get(&c)
                                .is_some_and(|ms| ms.contains(&(m.as_str(), true)))
                                || inherits(c, &m) && called(&mut cursor))
                        {
                            found.push((
                                Use {
                                    owner,
                                    name: name.clone(),
                                    member: Some(m),
                                },
                                scope,
                            ));
                        }
                        found.push((
                            Use {
                                owner,
                                name,
                                member,
                            },
                            scope,
                        ));
                    }
                }
            }
            // `this.m` and `super.m` inside a stored class (decisions 0051 and 0078).
            "this" | "super" => {
                if let Some(&(_, This::Member(c, is_static))) = this_at.last()
                    && let Some(m) = member_read(&mut cursor, src)
                {
                    // A method of the class of that name, static in a static member and an
                    // instance one elsewhere.
                    let declares = |k: &u32| {
                        methods
                            .get(k)
                            .is_some_and(|ms| ms.contains(&(m.as_str(), is_static)))
                    };
                    let name = if node.kind() == "this" {
                        // A binding the symbol declares itself would take the use over in the
                        // graph, which resolves the symbol's bindings first: nothing is stored
                        // then. A member the class may inherit only when it is called.
                        let name = &out.symbols[c as usize].name;
                        let rebound =
                            owner.is_some_and(|o| owned.contains_key(&(o, name.as_str())));
                        (!rebound && (declares(&c) || inherits(c, &m) && called(&mut cursor)))
                            .then(|| name.clone())
                    } else {
                        // `super.m`, read from the class's bases past itself, when the file knows
                        // its base: any member of a binding's or a chain's; of a class of the
                        // file, a method of the kind `this` would need, or a member it may
                        // inherit itself (decision 0078).
                        heirs
                            .get(&c)
                            .and_then(|h| h.base.as_deref())
                            .filter(|b| match classes.get(b) {
                                Some(k) if !file_bound.contains(b) => {
                                    declares(k)
                                        || heirs.get(k).is_some_and(|h| {
                                            h.base.is_some() && !h.own.contains(m.as_str())
                                        })
                                }
                                _ => true,
                            })
                            .map(|_| SUPER.to_string())
                    };
                    if let Some(name) = name {
                        members.push(Use {
                            owner,
                            name,
                            member: Some(m),
                        });
                    }
                }
            }
            _ => {
                let mut names = Vec::new();
                declares(node, is_owner, dynamic, &mut names, &mut skip);
                if node.kind() == "variable_declaration" {
                    let mut cursor = node.walk();
                    vars.extend(node.named_children(&mut cursor).map(|d| d.id()));
                }
                if let Some(name) = dynamic.through.get(&node.id()) {
                    patterns.push((node.id(), name.as_str(), scope));
                }
                if !names.is_empty() {
                    // A declaration's name is declared around it, a `var` in its function; any
                    // other name (a parameter, a function or class expression's own name, a type
                    // parameter) in the scope the node opens, else the one it is in.
                    let into = match node.kind() {
                        "function_declaration"
                        | "generator_function_declaration"
                        | "class_declaration"
                        | "abstract_class_declaration"
                        | "interface_declaration"
                        | "enum_declaration"
                        | "type_alias_declaration" => outer,
                        "variable_declarator" if vars.contains(&node.id()) => {
                            nearest(Scope::Function)
                        }
                        // `for (var x in …)`: its function's (audit 51, 1d).
                        "for_in_statement"
                            if node
                                .child_by_field_name("kind")
                                .is_some_and(|k| k.kind() == "var") =>
                        {
                            nearest(Scope::Function)
                        }
                        // `infer U`: its conditional type's, past the object and function types
                        // inside it (audit 51, 1c).
                        "infer_type" => match nearest(Scope::Conditional) {
                            0 => scope,
                            c => c,
                        },
                        _ => scope,
                    };
                    let set = declared.entry(into).or_default();
                    set.extend(names.into_iter().map(|n| node_text(src, n)));
                }
            }
        }
        if descend && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                let hidden = |name: &str, mut s: u32| loop {
                    if declared.get(&s).is_some_and(|d| d.contains(name)) {
                        return true;
                    }
                    if s == 0 {
                        return false;
                    }
                    s = parents[s as usize];
                };
                let mut found: Vec<Use> = found
                    .into_iter()
                    .filter(|(u, s)| {
                        // A name that stands for the very symbol using it (`C.m` inside the class
                        // `C` still uses `m`).
                        let itself = u.member.is_none()
                            && u.owner.is_some_and(|o| {
                                first.get(u.name.as_str()) == Some(&o)
                                    && !owned.contains_key(&(o, u.name.as_str()))
                                    && !file_bound.contains(u.name.as_str())
                            });
                        !itself && !hidden(&u.name, *s)
                    })
                    .map(|(u, _)| u)
                    .collect();
                unused_bindings(&bindings[dynamic.first..], &owned, &mut found);
                found.append(&mut members);
                found.sort();
                found.dedup();
                let shadowed = patterns
                    .iter()
                    .filter(|(_, name, s)| hidden(name, *s))
                    .map(|&(id, _, _)| id)
                    .collect();
                return (found, shadowed);
            }
            depth -= 1;
        }
    }
}

/// The member read from a namespace binding: `ns.member` as a value, a type or a JSX name.
fn member_of(node: Node, src: &[u8]) -> Option<String> {
    let parent = node.parent()?;
    let field = match parent.kind() {
        "member_expression" if field_is(parent, "object", node) => "property",
        "nested_identifier" if field_is(parent, "object", node) => "property",
        "nested_type_identifier" if field_is(parent, "module", node) => "name",
        _ => return None,
    };
    parent
        .child_by_field_name(field)
        .filter(|p| p.kind() != "private_property_identifier")
        .map(|p| node_text(src, p))
}

/// What `this` is from one node of the walk on (decision 0051).
#[derive(Clone, Copy)]
enum This {
    /// A function, an object literal's method, a decorator, a class member's computed key or a
    /// member of a class Beacon does not store: `this.m` names nothing.
    Fresh,
    /// A class's body outside its members (its heritage, its methods' decorators): nothing; its
    /// members get the stored class (its position), if any.
    Class(Option<u32>),
    /// A member of a stored class, and whether it is static (a static method, field or block).
    Member(u32, bool),
}

/// Whether a class member is written `static`: a static method, field or block.
fn is_static(member: Node) -> bool {
    let mut cursor = member.walk();
    member
        .children(&mut cursor)
        .any(|c| !c.is_named() && c.kind() == "static")
}

/// The member read from the node at `cursor` when it is the object of `x.m`, `x?.m` or `x['m']`
/// (a string literal): `m`, a `#private` name as written; none for an empty name (`x['']`, or
/// the missing name of a broken `x.`, audit 44 WO2). Reaches the parent through the cursor
/// (`Node::parent` walks down from the root) and leaves the cursor on the node.
fn member_read(cursor: &mut TreeCursor, src: &[u8]) -> Option<String> {
    if cursor.field_name() != Some("object") {
        return None;
    }
    let id = cursor.node().id();
    if !cursor.goto_parent() {
        return None;
    }
    let parent = cursor.node();
    cursor.goto_first_child();
    while cursor.node().id() != id && cursor.goto_next_sibling() {}
    let member = match parent.kind() {
        "member_expression" => parent
            .child_by_field_name("property")
            .map(|p| node_text(src, p)),
        "subscript_expression" => string_value(parent.child_by_field_name("index")?, src),
        _ => None,
    };
    member.filter(|m| !m.is_empty())
}

/// Whether the member read at `cursor` (the object of `x.m` or `x['m']`, as `member_read` found
/// it) is called: `x.m()`, `x?.m()`, `x.m?.()`, `x.m!()`, a tagged template. Leaves the cursor
/// on the node.
fn called(cursor: &mut TreeCursor) -> bool {
    let id = cursor.node().id();
    if !cursor.goto_parent() {
        return false;
    }
    let mut call = cursor.field_name() == Some("function");
    // `x.m!()`: the member wrapped in a non-null assertion (audit 44).
    let member = cursor.node().id();
    if !call && cursor.goto_parent() {
        call = cursor.node().kind() == "non_null_expression"
            && cursor.field_name() == Some("function");
        cursor.goto_first_child();
        while cursor.node().id() != member && cursor.goto_next_sibling() {}
    }
    cursor.goto_first_child();
    while cursor.node().id() != id && cursor.goto_next_sibling() {}
    call
}

/// The stored classes among the program's statements, as (position, node): declared, exported
/// or the default export's (decision 0078).
fn stored_classes<'t>(statements: &[Node<'t>], out: &Out) -> impl Iterator<Item = (u32, Node<'t>)> {
    statements.iter().filter_map(|&st| {
        let node = if st.kind() == "export_statement" {
            st.child_by_field_name("declaration")
                .or_else(|| st.child_by_field_name("value"))?
        } else {
            st
        };
        let &k = out.owners.get(&node.id())?;
        (out.symbols[k as usize].kind == "class").then_some((k, node))
    })
}

/// The base a class `extends`, named as a use of it is, when the file knows it (`knows(name,
/// true)` for a plain name, `knows(head, false)` for the first name of a chain): a plain name
/// (`extends Base`, `extends Base<T>`), or a chain of names (`extends ns.Base`, `a.b.Base`).
/// A call (`mixin(Base)`), a class expression or any other expression gives none (decision
/// 0078).
fn known_base(class: Node, src: &[u8], knows: impl Fn(&str, bool) -> bool) -> Option<String> {
    let mut cursor = class.walk();
    let heritage = class
        .named_children(&mut cursor)
        .find(|n| n.kind() == "class_heritage")?;
    let mut cursor = heritage.walk();
    let extends = heritage
        .named_children(&mut cursor)
        .find(|n| n.kind() == "extends_clause")?;
    let mut value = extends.child_by_field_name("value")?;
    // The chain's names from the last, walking down the objects.
    let mut names = Vec::new();
    while value.kind() == "member_expression" {
        let property = value
            .child_by_field_name("property")
            .filter(|p| p.kind() == "property_identifier")
            .filter(|_| value.child_by_field_name("optional_chain").is_none())?;
        names.push(node_text(src, property));
        value = value.child_by_field_name("object")?;
    }
    if value.kind() != "identifier" {
        return None;
    }
    let head = node_text(src, value);
    if !knows(&head, names.is_empty()) {
        return None;
    }
    names.push(head);
    names.reverse();
    Some(names.join("."))
}

/// A stored class's base and the names of its members (decision 0078).
struct Heir {
    /// The base it extends, when the file knows it (`known_base`).
    base: Option<String>,
    /// The names of its methods, fields and abstract methods and signatures, as `this.m` reads
    /// them (a quoted name without its quotes, a `#private` one with its `#`).
    own: HashSet<String>,
}

impl Heir {
    fn of(class: Node, base: Option<String>, src: &[u8]) -> Heir {
        let mut own = HashSet::new();
        if base.is_some()
            && let Some(body) = class.child_by_field_name("body")
        {
            let mut cursor = body.walk();
            for member in body.named_children(&mut cursor) {
                if matches!(
                    member.kind(),
                    "method_definition"
                        | "public_field_definition"
                        | "abstract_method_signature"
                        | "method_signature"
                ) && let Some(n) = member.child_by_field_name("name")
                    && let Some(name) = name_text(n, src)
                {
                    if name == "constructor"
                        && let Some(params) = member.child_by_field_name("parameters")
                    {
                        parameter_properties(params, src, &mut own);
                    }
                    own.insert(name);
                }
            }
        }
        Heir { base, own }
    }
}

/// The names of a constructor's parameter properties (`constructor(private pay: Payer)`,
/// `readonly`, `override`), which are fields of its class, added to `own`.
fn parameter_properties(params: Node, src: &[u8], own: &mut HashSet<String>) {
    let mut cursor = params.walk();
    for p in params.named_children(&mut cursor) {
        let mut inner = p.walk();
        let property = p.children(&mut inner).any(|c| {
            matches!(
                c.kind(),
                "accessibility_modifier" | "override_modifier" | "readonly"
            )
        });
        if property
            && let Some(pattern) = p
                .child_by_field_name("pattern")
                .filter(|n| n.kind() == "identifier")
        {
            own.insert(node_text(src, pattern));
        }
    }
}

fn field_is(parent: Node, field: &str, node: Node) -> bool {
    parent
        .child_by_field_name(field)
        .is_some_and(|c| c.id() == node.id())
}

/// The names `node` declares in the scope it is in, added to `names` and their nodes to `skip`.
/// A symbol's own name is skipped but not declared.
fn declares<'t>(
    node: Node<'t>,
    is_owner: bool,
    dynamic: &Dynamic,
    names: &mut Vec<Node<'t>>,
    skip: &mut HashSet<usize>,
) {
    // The names a dynamic import or `require` binds are bindings, not locals; the others it
    // declares (a nested pattern, a rest element) are locals.
    if dynamic.declarators.contains(&node.id()) {
        if let Some(n) = node.child_by_field_name("name") {
            let mut found = Vec::new();
            pattern_names(n, &mut found);
            for f in found {
                skip.insert(f.id());
                if !dynamic.bound.contains(&f.id()) {
                    names.push(f);
                }
            }
        }
        return;
    }
    let mut add = |n: Node<'t>, names: &mut Vec<Node<'t>>| {
        let mut found = Vec::new();
        pattern_names(n, &mut found);
        for f in found {
            skip.insert(f.id());
            names.push(f);
        }
    };
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "function_expression"
        | "generator_function"
        | "class_declaration"
        | "abstract_class_declaration"
        | "class"
        | "interface_declaration"
        | "enum_declaration"
        | "type_alias_declaration"
        | "variable_declarator" => {
            if let Some(n) = node.child_by_field_name("name") {
                if is_owner {
                    skip.insert(n.id());
                } else {
                    add(n, names);
                }
            }
        }
        "required_parameter" | "optional_parameter" => {
            for field in ["pattern", "name"] {
                if let Some(n) = node.child_by_field_name(field) {
                    add(n, names);
                }
            }
        }
        "arrow_function" => {
            if let Some(n) = node.child_by_field_name("parameter") {
                add(n, names);
            }
        }
        "catch_clause" => {
            if let Some(n) = node.child_by_field_name("parameter") {
                add(n, names);
            }
        }
        "for_in_statement" => {
            if node.child_by_field_name("kind").is_some()
                && let Some(n) = node.child_by_field_name("left")
            {
                add(n, names);
            }
        }
        // Type parameters, an index signature's key, a mapped type's key, `infer U`.
        "type_parameter" | "index_signature" | "mapped_type_clause" | "infer_type" => {
            let n = match node.kind() {
                "infer_type" => node.named_child(0),
                _ => node.child_by_field_name("name"),
            };
            if let Some(n) = n {
                skip.insert(n.id());
                names.push(n);
            }
        }
        // An overload or `declare function` signature, and a namespace: a name, not a use.
        "function_signature" | "internal_module" | "module" => {
            let mut n = node.child_by_field_name("name");
            while let Some(m) = n.filter(|m| m.kind() == "nested_identifier") {
                n = m.child_by_field_name("object");
            }
            if let Some(n) = n {
                skip.insert(n.id());
            }
        }
        _ => {}
    }
}

/// The kind of a scope (decision 0082).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A function's, or a namespace's or module's body: a `var` inside it is declared there.
    Function,
    /// A conditional type, where an `infer U` inside it is declared.
    Conditional,
    /// Any other.
    Block,
}

/// The kind of scope a node opens, if any: a function's (a function, arrow function, method or
/// class static block, and a namespace, `declare module` or `declare global`, whose `var` is no
/// file's, audit 51 1a), a conditional type's, or a block's (`is_block_scope`).
fn scope_of(node: Node) -> Option<Scope> {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "function_expression"
        | "generator_function"
        | "arrow_function"
        | "method_definition"
        | "class_static_block"
        | "internal_module"
        | "module" => Some(Scope::Function),
        // `declare global { … }` (its block is a child of its own); `declare const x` opens none.
        "ambient_declaration" => {
            let mut cursor = node.walk();
            let body = node
                .named_children(&mut cursor)
                .any(|c| c.kind() == "statement_block");
            body.then_some(Scope::Function)
        }
        "conditional_type" => Some(Scope::Conditional),
        kind => is_block_scope(kind).then_some(Scope::Block),
    }
}

/// Whether a node of this kind opens a scope of its own that is no function's: a block, a loop
/// or `catch` declaring its variable, a class, and the types declaring type parameters,
/// parameters or keys (decision 0082).
fn is_block_scope(kind: &str) -> bool {
    matches!(
        kind,
        "statement_block"
            | "switch_body"
            | "for_statement"
            | "for_in_statement"
            | "catch_clause"
            | "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "interface_declaration"
            | "type_alias_declaration"
            | "function_signature"
            | "method_signature"
            | "abstract_method_signature"
            | "call_signature"
            | "construct_signature"
            | "function_type"
            | "constructor_type"
            | "object_type"
            | "index_signature"
    )
}

/// A binding of a destructuring (`const { a } = await import(…)`, `const { a } = ns`) that no
/// use in `found` names is a use of its own, by the symbol it applies to (none: the file): the
/// pattern names it in code and breaks when the name goes (decision 0082). `bindings` are
/// those the declarators gave, not an `import` statement's: an unused import is the import
/// graph's. A namespace binding gives none.
fn unused_bindings(bindings: &[Binding], owned: &HashMap<(u32, &str), bool>, found: &mut Vec<Use>) {
    let mut in_owner: HashSet<(u32, &str)> = HashSet::new();
    let mut in_file: HashSet<&str> = HashSet::new();
    for u in found.iter() {
        match u.owner {
            Some(o) if owned.contains_key(&(o, u.name.as_str())) => {
                in_owner.insert((o, u.name.as_str()));
            }
            _ => {
                in_file.insert(u.name.as_str());
            }
        }
    }
    let unused: Vec<Use> = bindings
        .iter()
        .filter(|b| {
            b.imported != "*"
                && match b.owner {
                    Some(o) => !in_owner.contains(&(o, b.local.as_str())),
                    None => !in_file.contains(b.local.as_str()),
                }
        })
        .map(|b| Use {
            owner: b.owner,
            name: b.local.clone(),
            member: None,
        })
        .collect();
    found.extend(unused);
}

/// The identifiers a binding pattern declares; default values are not part of it. Walked with
/// a stack of its own: a pattern can be nested deeper than a thread's stack.
fn pattern_names<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let mut todo = vec![node];
    while let Some(node) = todo.pop() {
        match node.kind() {
            "identifier" | "type_identifier" | "shorthand_property_identifier_pattern" => {
                out.push(node)
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut cursor = node.walk();
                let at = todo.len();
                todo.extend(node.named_children(&mut cursor));
                // Popped in source order.
                todo[at..].reverse();
            }
            "pair_pattern" => todo.extend(node.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => {
                todo.extend(node.child_by_field_name("left"))
            }
            _ => {}
        }
    }
}

/// The specifier of a call `import('s')` or `require('s')` written as a string literal, and
/// whether it is `require`.
fn import_call(call: Node, src: &[u8]) -> Option<(String, bool)> {
    if call.kind() != "call_expression" {
        return None;
    }
    let callee = call.child_by_field_name("function")?;
    let is_require = callee.kind() == "identifier" && &src[callee.byte_range()] == b"require";
    if callee.kind() != "import" && !is_require {
        return None;
    }
    let arg = call.child_by_field_name("arguments")?.named_child(0)?;
    Some((string_value(arg, src)?, is_require))
}

/// The specifier of a declarator's value that gives bindings: `await import('s')`, or
/// `require('s')` awaited or not. An `import('s')` not awaited is a promise, not the module.
fn dynamic_spec(value: Node, src: &[u8]) -> Option<String> {
    match value.kind() {
        "await_expression" => import_call(value.named_child(0)?, src).map(|(s, _)| s),
        _ => import_call(value, src)
            .filter(|(_, is_require)| *is_require)
            .map(|(s, _)| s),
    }
}

/// The dynamic declarators of a file and the name nodes they give a binding, by node id; and
/// the position of the first binding they give in the file's, after those of its `import`
/// statements.
#[derive(Default)]
struct Dynamic {
    declarators: HashSet<usize>,
    bound: HashSet<usize>,
    first: usize,
    /// The declarators destructuring a namespace binding, by node id, with its name.
    through: HashMap<usize, String>,
}

/// The bindings of the declarators of dynamic imports, then of the patterns destructured from
/// a namespace binding (`const { a, b: c } = ns`, `ns` an `import * as ns` or `const ns = await
/// import(…)` of the symbol the pattern is in, else of the file: each name a binding as a
/// dynamic import's pattern gives, decision 0082), but for those of `skip`; added to `out`.
fn all_dynamic(
    declarators: &[Declarator],
    destructured: &[Declarator],
    skip: &HashSet<usize>,
    src: &[u8],
    out: &mut Vec<Binding>,
) -> Dynamic {
    let mut dynamic = Dynamic {
        first: out.len(),
        ..Dynamic::default()
    };
    dynamic_bindings(declarators, src, out, &mut dynamic);
    if destructured.is_empty() || !out.iter().any(|b| b.imported == "*") {
        return dynamic;
    }
    let mut through: Vec<Declarator> = Vec::new();
    for (node, name, owner) in destructured {
        if skip.contains(&node.id()) {
            continue;
        }
        let of = |o: Option<u32>| out.iter().find(|b| b.owner == o && &b.local == name);
        if let Some(ns) = of(*owner).or_else(|| of(None))
            && ns.imported == "*"
        {
            through.push((*node, ns.spec.clone(), *owner));
            dynamic.through.insert(node.id(), name.clone());
        }
    }
    dynamic_bindings(&through, src, out, &mut dynamic);
    dynamic
}

/// The bindings of the declarators `imports` found, added to `out` and their nodes to
/// `dynamic`: a name is a namespace binding, an object pattern one binding per property (a
/// nested pattern or a rest element gives none). A binding declared inside a symbol applies to
/// that symbol's uses only; one declared outside every symbol (a test callback included) to the
/// whole file. A local name already bound in the same place (by a static import, or an earlier
/// dynamic one) keeps its first binding.
fn dynamic_bindings(
    declarators: &[Declarator],
    src: &[u8],
    out: &mut Vec<Binding>,
    dynamic: &mut Dynamic,
) {
    let mut seen: HashSet<(Option<u32>, String)> =
        out.iter().map(|b| (b.owner, b.local.clone())).collect();
    for (node, spec, owner) in declarators {
        dynamic.declarators.insert(node.id());
        let Some(name) = node.child_by_field_name("name") else {
            continue;
        };
        // (the node of the local name, the imported name)
        let mut found: Vec<(Node, String)> = Vec::new();
        match name.kind() {
            "identifier" => found.push((name, "*".to_string())),
            "object_pattern" => {
                let mut c = name.walk();
                for p in name.named_children(&mut c) {
                    let pair = match p.kind() {
                        "shorthand_property_identifier_pattern" => Some((p, node_text(src, p))),
                        "object_assignment_pattern" => p
                            .child_by_field_name("left")
                            .filter(|l| l.kind() == "shorthand_property_identifier_pattern")
                            .map(|l| (l, node_text(src, l))),
                        "pair_pattern" => {
                            let key = p
                                .child_by_field_name("key")
                                .filter(|k| {
                                    k.kind() == "property_identifier" || k.kind() == "string"
                                })
                                .and_then(|k| name_text(k, src));
                            let value =
                                p.child_by_field_name("value").and_then(|v| match v.kind() {
                                    "identifier" => Some(v),
                                    "assignment_pattern" => v
                                        .child_by_field_name("left")
                                        .filter(|l| l.kind() == "identifier"),
                                    _ => None,
                                });
                            value.zip(key)
                        }
                        _ => None,
                    };
                    found.extend(pair);
                }
            }
            _ => {}
        }
        for (local, imported) in found {
            dynamic.bound.insert(local.id());
            let local = node_text(src, local);
            if seen.insert((*owner, local.clone())) {
                out.push(Binding {
                    local,
                    imported,
                    spec: spec.clone(),
                    owner: *owner,
                });
            }
        }
    }
}
