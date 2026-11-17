//! Imports and uses of a Python file, from the blob alone (decision 0041). A specifier is a
//! module path as written, relative ones with their leading dots (`a.b`, `.models`, `..`); a
//! `from` import's name is written through it (`from .models import Item` is `.models.Item`),
//! since the blob cannot tell a submodule from a name of the module: the resolver says which.
//! A chain of attributes on a module an `import` statement bound (`a.b.c.f()` after
//! `import a.b.c`) gets a binding of its own, named by the chain as written, its specifier cut
//! after the name it reaches: the first capitalized name after the module part the file
//! imports, else its last. Every name a file-level import binds is also an export, since another
//! file may import it from this module.

use super::python;
use super::uses::{Binding, Export, Use, Uses};
use super::{Extracted, Symbol, node_text};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

/// Most names of a module path or an attribute chain read; a longer one is left out.
const MAX_SEGMENTS: usize = 32;
/// Builtin names not kept as uses when a glob import could give any name.
const BUILTINS: &[&str] = &[
    "Exception",
    "False",
    "None",
    "True",
    "abs",
    "all",
    "any",
    "ascii",
    "bin",
    "bool",
    "breakpoint",
    "bytearray",
    "bytes",
    "callable",
    "chr",
    "classmethod",
    "compile",
    "complex",
    "delattr",
    "dict",
    "dir",
    "divmod",
    "enumerate",
    "eval",
    "exec",
    "filter",
    "float",
    "format",
    "frozenset",
    "getattr",
    "globals",
    "hasattr",
    "hash",
    "help",
    "hex",
    "id",
    "input",
    "int",
    "isinstance",
    "issubclass",
    "iter",
    "len",
    "list",
    "locals",
    "map",
    "max",
    "memoryview",
    "min",
    "next",
    "object",
    "oct",
    "open",
    "ord",
    "pow",
    "print",
    "property",
    "range",
    "repr",
    "reversed",
    "round",
    "set",
    "setattr",
    "slice",
    "sorted",
    "staticmethod",
    "str",
    "sum",
    "super",
    "tuple",
    "type",
    "vars",
    "zip",
];

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let found = python::symbols(tree, src);
    let mut w = Walk {
        src,
        symbols: &found.symbols,
        owners: found
            .nodes
            .iter()
            .enumerate()
            .map(|(k, &id)| (id, k as u32))
            .collect(),
        uses: Uses::default(),
        imports: Vec::new(),
        edges: HashSet::new(),
        refs: Vec::new(),
        declared: HashMap::new(),
        heads: HashMap::new(),
        modules: Vec::new(),
        glob: false,
    };
    w.walk(tree.root_node());
    let uses = w.finish();
    let imports = std::mem::take(&mut w.imports);
    Extracted {
        symbols: found.symbols,
        imports,
        uses,
    }
}

/// A reference found in a symbol or the file, before it is checked against the file's names.
enum Ref {
    Name(String),
    /// A name and the attributes read from it (`a.b.c`).
    Chain(Vec<String>),
}

/// Where a node sits.
#[derive(Clone, Copy)]
struct Cx {
    owner: Option<u32>,
    /// The bytes of the innermost function, lambda or class it is in (the whole file at the
    /// top).
    scope: (usize, usize),
    /// In a pattern (an assignment's target, a parameter, a loop variable, a capture): a name
    /// is declared, not used.
    pattern: bool,
    /// In a pattern, the bytes where the names it declares are seen.
    sees: (usize, usize),
}

impl Cx {
    fn expression(self) -> Cx {
        Cx {
            pattern: false,
            ..self
        }
    }

    fn declaring(self, sees: (usize, usize)) -> Cx {
        Cx {
            pattern: true,
            sees,
            ..self
        }
    }
}

/// Per name declared inside one owner, the bytes where each declaration hides its uses.
type Declared = HashMap<String, Vec<(usize, usize)>>;

struct Walk<'s> {
    src: &'s [u8],
    symbols: &'s [Symbol],
    /// A symbol's node id to its position.
    owners: HashMap<usize, u32>,
    uses: Uses,
    imports: Vec<String>,
    /// `imports`, to add each once without a scan.
    edges: HashSet<String>,
    /// Each reference with its owner and the byte it starts at.
    refs: Vec<(Option<u32>, usize, Ref)>,
    /// Per owner and name, the bytes where a name declared inside it hides its uses: after its
    /// binding to the end of its scope (fifth audit U1).
    declared: HashMap<Option<u32>, Declared>,
    /// Per owner (`None`: the file) and name, the module path an `import` statement bound the
    /// name to: `a` for `import a.b.c`, `a.b.c` for `import a.b.c as d`.
    heads: HashMap<(Option<u32>, String), Vec<String>>,
    /// The module paths `import` statements name, each once: where a chain's module part ends.
    modules: Vec<Vec<String>>,
    /// Whether a glob import (`from m import *`) could give any name.
    glob: bool,
}

/// A node's named children with their field names.
fn kids<'t>(node: Node<'t>) -> Vec<(Option<&'t str>, Node<'t>)> {
    let mut out = Vec::new();
    let mut c = node.walk();
    if c.goto_first_child() {
        loop {
            if c.node().is_named() {
                out.push((c.field_name(), c.node()));
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    out
}

/// Whether `name` starts with an uppercase letter: a class or a constant, not a module.
fn capitalized(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase())
}

impl Walk<'_> {
    fn text(&self, node: Node) -> String {
        node_text(self.src, node)
    }

    /// The names of a `dotted_name`.
    fn dotted(&self, node: Node) -> Vec<String> {
        let mut c = node.walk();
        node.named_children(&mut c)
            .filter(|n| n.kind() == "identifier")
            .map(|n| self.text(n))
            .collect()
    }

    /// The names of an attribute chain on a name (`a.b.c`), or `None` when it starts at
    /// anything else (`f().x`); an empty chain when it is longer than `MAX_SEGMENTS`. A loop:
    /// chains can nest deep.
    fn chain(&self, node: Node) -> Option<Vec<String>> {
        let mut out = Vec::new();
        let mut n = node;
        loop {
            match n.kind() {
                "attribute" => {
                    if out.len() <= MAX_SEGMENTS {
                        out.push(self.text(n.child_by_field_name("attribute")?));
                    }
                    n = n.child_by_field_name("object")?;
                }
                "identifier" => {
                    out.push(self.text(n));
                    break;
                }
                _ => return None,
            }
        }
        if out.len() > MAX_SEGMENTS {
            return Some(Vec::new());
        }
        out.reverse();
        Some(out)
    }

    fn declare(&mut self, owner: Option<u32>, name: String, seen: (usize, usize)) {
        self.declared
            .entry(owner)
            .or_default()
            .entry(name)
            .or_default()
            .push(seen);
    }

    fn edge(&mut self, spec: &str) {
        if self.edges.insert(spec.to_string()) {
            self.imports.push(spec.to_string());
        }
    }

    fn bind(&mut self, local: String, imported: String, spec: String, owner: Option<u32>) {
        self.edge(&spec);
        if owner.is_none() && !local.contains('.') {
            self.uses.exports.push(Export {
                name: local.clone(),
                target: imported.clone(),
                spec: Some(spec.clone()),
            });
        }
        self.uses.bindings.push(Binding {
            local,
            imported,
            spec,
            owner,
        });
    }

    /// The reference a `dotted_name` outside an import makes (a value pattern `Color.RED`, a
    /// class pattern's class), or the name it declares (a capture).
    fn dotted_ref(&mut self, node: Node, cx: Cx) {
        let segs = self.dotted(node);
        match segs.len() {
            0 => {}
            1 if cx.pattern => {
                let name = segs.into_iter().next().unwrap_or_default();
                self.declare(cx.owner, name, cx.sees);
            }
            1 => self.refs.push((
                cx.owner,
                node.start_byte(),
                Ref::Name(segs.into_iter().next().unwrap_or_default()),
            )),
            n if n <= MAX_SEGMENTS => {
                self.refs
                    .push((cx.owner, node.start_byte(), Ref::Chain(segs)))
            }
            _ => {}
        }
    }

    fn walk(&mut self, root: Node) {
        let top = Cx {
            owner: None,
            scope: (0, usize::MAX),
            pattern: false,
            sees: (0, 0),
        };
        let mut stack: Vec<(Node, Cx)> = vec![(root, top)];
        while let Some((node, mut cx)) = stack.pop() {
            let symbol = self.owners.get(&node.id()).copied();
            if symbol.is_some() {
                cx.owner = symbol;
            }
            let kind = node.kind();
            match kind {
                "comment"
                | "future_import_statement"
                | "global_statement"
                | "nonlocal_statement"
                | "type_conversion" => {}
                "import_statement" => self.import(node, cx.owner),
                "import_from_statement" => self.import_from(node, cx.owner),
                // A string's text is not read; an f-string's expressions are.
                "string" => {
                    let mut c = node.walk();
                    let parts: Vec<Node> = node
                        .named_children(&mut c)
                        .filter(|n| n.kind() == "interpolation")
                        .collect();
                    for p in parts.into_iter().rev() {
                        stack.push((p, cx.expression()));
                    }
                }
                "identifier" => {
                    let name = self.text(node);
                    if cx.pattern {
                        self.declare(cx.owner, name, cx.sees);
                    } else {
                        self.refs
                            .push((cx.owner, node.start_byte(), Ref::Name(name)));
                    }
                }
                "dotted_name" => self.dotted_ref(node, cx),
                // An attribute is read from its object, also in an assignment's target.
                "attribute" => match self.chain(node) {
                    Some(segs) => {
                        if !segs.is_empty() {
                            self.refs
                                .push((cx.owner, node.start_byte(), Ref::Chain(segs)));
                        }
                    }
                    None => {
                        let mut n = node;
                        while n.kind() == "attribute" {
                            match n.child_by_field_name("object") {
                                Some(o) => n = o,
                                None => break,
                            }
                        }
                        if n.kind() != "attribute" {
                            stack.push((n, cx.expression()));
                        }
                    }
                },
                "keyword_argument" => {
                    if let Some(v) = node.child_by_field_name("value") {
                        stack.push((v, cx.expression()));
                    }
                }
                // A class pattern's class is a use; a keyword pattern's keyword is no name.
                "class_pattern" | "keyword_pattern" => {
                    for (i, (_, c)) in kids(node).into_iter().enumerate().rev() {
                        match (kind, i) {
                            ("class_pattern", 0) => stack.push((c, cx.expression())),
                            ("keyword_pattern", 0) => {}
                            _ => stack.push((c, cx)),
                        }
                    }
                }
                _ => self.children(node, symbol.is_some(), cx, &mut stack),
            }
        }
    }

    /// Pushes the children of a node no rule above took, with what each child's place makes
    /// of it: a scope, a pattern, an expression.
    fn children<'t>(
        &mut self,
        node: Node<'t>,
        symbol: bool,
        cx: Cx,
        stack: &mut Vec<(Node<'t>, Cx)>,
    ) {
        let kind = node.kind();
        let range = (node.start_byte(), node.end_byte());
        let definition = matches!(kind, "function_definition" | "class_definition");
        // A `def` or `class` that is no symbol (nested in a function) declares its name from
        // there to the end of the enclosing scope.
        if definition
            && !symbol
            && !node
                .parent()
                .is_some_and(|p| self.owners.contains_key(&p.id()))
            && let Some(name) = node.child_by_field_name("name")
        {
            let name = self.text(name);
            self.declare(cx.owner, name, (node.start_byte(), cx.scope.1));
        }
        let mut inner = cx;
        if definition || kind == "lambda" {
            inner.scope = range;
        }
        // Where a statement's targets are seen: after the statement to the end of its scope.
        let after = (node.end_byte(), cx.scope.1);
        for (field, child) in kids(node).into_iter().rev() {
            let c = match (kind, field) {
                ("function_definition" | "class_definition", Some("name" | "type_parameters")) => {
                    continue;
                }
                ("function_definition" | "lambda", Some("parameters")) => {
                    let body = node
                        .child_by_field_name("body")
                        .map_or(child.end_byte(), |b| b.start_byte());
                    inner.declaring((body, range.1))
                }
                ("function_definition" | "class_definition" | "lambda", _) => inner.expression(),
                (
                    "default_parameter" | "typed_default_parameter" | "typed_parameter",
                    Some("type" | "value"),
                ) => cx.expression(),
                ("assignment" | "augmented_assignment", Some("left")) => cx.declaring(after),
                ("assignment" | "augmented_assignment", _) => cx.expression(),
                ("for_statement", Some("left")) => {
                    let from = node
                        .child_by_field_name("right")
                        .map_or(node.end_byte(), |r| r.end_byte());
                    cx.declaring((from, cx.scope.1))
                }
                // A comprehension's variables are seen inside the comprehension.
                ("for_in_clause", Some("left")) => {
                    let whole = node
                        .parent()
                        .map_or(range, |p| (p.start_byte(), p.end_byte()));
                    cx.declaring(whole)
                }
                ("named_expression", Some("name")) => cx.declaring(after),
                ("as_pattern" | "except_clause", Some("alias")) => cx.declaring(after),
                ("case_clause", None) if child.kind() == "case_pattern" => {
                    cx.declaring((child.end_byte(), cx.scope.1))
                }
                ("subscript", _) => cx.expression(),
                _ => cx,
            };
            stack.push((child, c));
        }
    }

    /// `import a.b.c` binds the chain as written (`a` heads chains through `a.b.c`); `import
    /// a.b as d` binds `d`.
    fn import(&mut self, node: Node, owner: Option<u32>) {
        for (field, n) in kids(node) {
            if field != Some("name") {
                continue;
            }
            let (path, alias) = match n.kind() {
                "dotted_name" => (self.dotted(n), None),
                "aliased_import" => match (
                    n.child_by_field_name("name"),
                    n.child_by_field_name("alias"),
                ) {
                    (Some(p), Some(a)) => (self.dotted(p), Some(self.text(a))),
                    _ => continue,
                },
                _ => continue,
            };
            if path.is_empty() || path.len() > MAX_SEGMENTS {
                continue;
            }
            let spec = path.join(".");
            let last = path[path.len() - 1].clone();
            if !self.modules.contains(&path) {
                self.modules.push(path.clone());
            }
            match alias {
                Some(alias) => {
                    self.heads.entry((owner, alias.clone())).or_insert(path);
                    self.bind(alias, last, spec, owner);
                }
                None => {
                    self.heads
                        .entry((owner, path[0].clone()))
                        .or_insert_with(|| vec![path[0].clone()]);
                    self.bind(spec.clone(), last, spec, owner);
                }
            }
        }
    }

    /// `from m import x as y` binds `y` to `m.x`; `from m import *` is a glob binding of `m`.
    fn import_from(&mut self, node: Node, owner: Option<u32>) {
        let Some(m) = node.child_by_field_name("module_name") else {
            return;
        };
        let base = match m.kind() {
            "dotted_name" => self.dotted(m).join("."),
            "relative_import" => {
                let mut base = String::new();
                for (_, k) in kids(m) {
                    match k.kind() {
                        "import_prefix" => base.push_str(&self.text(k)),
                        "dotted_name" => base.push_str(&self.dotted(k).join(".")),
                        _ => {}
                    }
                }
                base.retain(|c| !c.is_whitespace());
                base
            }
            _ => return,
        };
        if base.is_empty() || base.split('.').count() > MAX_SEGMENTS {
            return;
        }
        for (field, n) in kids(node) {
            if n.kind() == "wildcard_import" {
                self.glob = true;
                self.bind("*".into(), "*".into(), base.clone(), owner);
                continue;
            }
            if field != Some("name") {
                continue;
            }
            let (name, local) = match n.kind() {
                "dotted_name" => {
                    let name = self.dotted(n).join(".");
                    (name.clone(), name)
                }
                "aliased_import" => match (
                    n.child_by_field_name("name"),
                    n.child_by_field_name("alias"),
                ) {
                    (Some(p), Some(a)) => (self.dotted(p).join("."), self.text(a)),
                    _ => continue,
                },
                _ => continue,
            };
            if name.is_empty() {
                continue;
            }
            let spec = if base.ends_with('.') {
                format!("{base}{name}")
            } else {
                format!("{base}.{name}")
            };
            self.bind(local, name, spec, owner);
        }
    }

    /// The uses that name a binding or a top-level symbol of the file (any name but a
    /// builtin's, when a glob import could give it), each chain on a module an `import` bound
    /// getting a binding of its own. Each (owner, name, member) once, sorted.
    fn finish(&mut self) -> Uses {
        let items: HashSet<&str> = self
            .symbols
            .iter()
            .filter(|s| s.parent.is_none())
            .map(|s| s.name.as_str())
            .collect();
        let bound: HashSet<String> = self
            .uses
            .bindings
            .iter()
            .filter(|b| b.local != "*")
            .map(|b| b.local.clone())
            .collect();
        // The file-level bindings' names, so that each chain gets its binding once.
        let mut by_local: HashSet<String> = self
            .uses
            .bindings
            .iter()
            .filter(|b| b.owner.is_none())
            .map(|b| b.local.clone())
            .collect();
        let refs = std::mem::take(&mut self.refs);
        let declared = std::mem::take(&mut self.declared);
        let mut out: Vec<Use> = Vec::new();
        for (owner, at, r) in refs {
            let hidden = |n: &str| {
                declared
                    .get(&owner)
                    .and_then(|d| d.get(n))
                    .is_some_and(|list| list.iter().any(|&(from, to)| from <= at && at < to))
            };
            let known = |n: &str| bound.contains(n) || items.contains(n);
            let open = |n: &str| {
                self.glob && !BUILTINS.contains(&n) && !(n.starts_with("__") && n.ends_with("__"))
            };
            match r {
                Ref::Name(n) => {
                    let itself = owner.is_some_and(|k| {
                        let s = &self.symbols[k as usize];
                        s.name == n && s.kind != "method" && !bound.contains(&n)
                    });
                    if !hidden(&n) && !itself && (known(&n) || open(&n)) {
                        out.push(Use {
                            owner,
                            name: n,
                            member: None,
                        });
                    }
                }
                Ref::Chain(segs) => {
                    let head = segs[0].as_str();
                    if hidden(head) {
                        continue;
                    }
                    let module = self
                        .heads
                        .get(&(owner, head.to_string()))
                        .or_else(|| self.heads.get(&(None, head.to_string())));
                    if let Some(module) = module {
                        let mut full = module.clone();
                        full.extend(segs[1..].iter().cloned());
                        // The module part: the longest module path an `import` names that the
                        // chain starts with.
                        let known_len = self
                            .modules
                            .iter()
                            .filter(|p| p.len() <= full.len() && full[..p.len()] == p[..])
                            .map(Vec::len)
                            .max()
                            .unwrap_or(0)
                            .max(module.len());
                        let end = if known_len >= full.len() {
                            full.len() - 1
                        } else {
                            let rest = &full[known_len..];
                            known_len
                                + rest
                                    .iter()
                                    .position(|s| capitalized(s))
                                    .unwrap_or(rest.len() - 1)
                        };
                        let local = segs[..=end + 1 - module.len()].join(".");
                        if by_local.insert(local.clone()) {
                            let spec = full[..=end].join(".");
                            let imported = full[end].clone();
                            self.edge(&spec);
                            self.uses.bindings.push(Binding {
                                local: local.clone(),
                                imported,
                                spec,
                                owner: None,
                            });
                        }
                        out.push(Use {
                            owner,
                            name: local,
                            member: None,
                        });
                    } else if known(head) {
                        out.push(Use {
                            owner,
                            name: head.to_string(),
                            member: None,
                        });
                        // An imported name may be a module: the attribute read from it is a
                        // use of its member.
                        if bound.contains(head) {
                            out.push(Use {
                                owner,
                                name: head.to_string(),
                                member: Some(segs[1].clone()),
                            });
                        }
                    } else if open(head) {
                        out.push(Use {
                            owner,
                            name: head.to_string(),
                            member: None,
                        });
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        let mut uses = std::mem::take(&mut self.uses);
        uses.uses = out;
        uses
    }
}
