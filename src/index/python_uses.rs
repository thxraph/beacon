//! Imports and uses of a Python file, from the blob alone (decision 0041). A specifier is a
//! module path as written, relative ones with their leading dots (`a.b`, `.models`, `..`); a
//! `from` import's name is written through it (`from .models import Item` is `.models.Item`),
//! since the blob cannot tell a submodule from a name of the module: the resolver says which.
//! A chain of attributes on a module an `import` statement bound (`a.b.c.f()` after
//! `import a.b.c`) gets a binding of its own, named by the chain as written, its specifier cut
//! after the name it reaches: the first capitalized name after the module part the file
//! imports, else its last. Every name a file-level import binds is also an export, since another
//! file may import it from this module. An `import a.b` statement also gives the edge
//! `import a.b` (`imports::PYTHON_STATEMENT`): the file it loads, which the resolver tells from
//! what `a.b` names once `a/__init__.py` has run. In a method, an attribute read through its
//! first parameter (`self.m`, `cls.m`) is a use of the receiver's member (`uses::RECEIVER`) when
//! its class declares a method `m`; `C.m`, `C` a class of the file declaring `m`, a use of `C`
//! with member `m` (decision 0069). A class with a base the file knows also stores its bases
//! (`uses::BASE`), `super().m` (`uses::SUPER`), and `self.m()` and `C.m()` calls of a member it
//! does not declare, which the graph looks up along the bases (decision 0070).

use super::python;
use super::uses::{BASE, Binding, Export, RECEIVER, SUPER, Use, Uses};
use super::{Extracted, Symbol, node_text};
use crate::imports::PYTHON_STATEMENT as STATEMENT;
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
        modules: HashSet::new(),
        glob: false,
        bases: HashMap::new(),
        called: HashSet::new(),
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
    /// A name and the attributes read from it (`a.b.c`), and whether a call calls the chain
    /// (`C.m()`).
    Chain(Vec<String>, bool),
    /// A member read through the receiver of a method of the class (by position), and whether
    /// it is called: `self.m`, `self.m()`.
    Receiver(u32, String, bool),
    /// A member read from `super()` in the class (by position): `super().m`.
    Super(u32, String),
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
    /// Bytes inside `sees` where they are not: a comprehension's first iterable, which runs in
    /// the enclosing scope (sixth audit P8). Empty when its start is not before its end.
    hole: (usize, usize),
    /// The id of the node's parent (sixth audit P4: `Node::parent` costs the depth).
    parent: usize,
    /// The bytes of the innermost comprehension and of its first iterable.
    comp: ((usize, usize), (usize, usize)),
    /// The bytes of the name of the receiver of the method holding it (its first parameter,
    /// `self` or `cls`), empty outside a method or where a nested function, lambda or class
    /// declares or hides it.
    receiver: (usize, usize),
    /// The class (by position) whose method or body holds it.
    class: Option<u32>,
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
            hole: (0, 0),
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
    /// The module paths `import` statements name: where a chain's module part ends.
    modules: HashSet<Vec<String>>,
    /// Whether a glob import (`from m import *`) could give any name.
    glob: bool,
    /// Per class (by position), its bases as written, in order (decision 0070): a name, a
    /// dotted name, the value of a subscript (`Repo[Item]` is `Repo`), `?` for any other
    /// expression; `object` and keyword arguments are left out.
    bases: HashMap<u32, Vec<String>>,
    /// The attribute nodes a call calls (`self.m()`), by id.
    called: HashSet<usize>,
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

/// The names a function's or lambda's parameters declare, in order (`*args` and `**kw` too).
fn parameter_names(params: Node) -> Vec<Node> {
    let mut out = Vec::new();
    for (_, p) in kids(params) {
        let name = match p.kind() {
            "identifier" => Some(p),
            "default_parameter" | "typed_default_parameter" => p.child_by_field_name("name"),
            _ => {
                let mut c = p.walk();
                p.named_children(&mut c).find(|n| n.kind() == "identifier")
            }
        };
        out.extend(name.filter(|n| n.kind() == "identifier"));
    }
    out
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

    /// Declares `name` where a pattern in `cx` makes it seen: `cx.sees` without `cx.hole`.
    fn declare_in(&mut self, cx: Cx, name: String) {
        let ((from, to), (h0, h1)) = (cx.sees, cx.hole);
        if h0 < h1 && from <= h0 && h1 <= to {
            self.declare(cx.owner, name.clone(), (from, h0));
            self.declare(cx.owner, name, (h1, to));
        } else {
            self.declare(cx.owner, name, cx.sees);
        }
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
                self.declare_in(cx, name);
            }
            1 => self.refs.push((
                cx.owner,
                node.start_byte(),
                Ref::Name(segs.into_iter().next().unwrap_or_default()),
            )),
            n if n <= MAX_SEGMENTS => {
                self.refs
                    .push((cx.owner, node.start_byte(), Ref::Chain(segs, false)))
            }
            _ => {}
        }
    }

    /// At the node of the symbol `k`: a class holds its body's receiver uses and gives its bases
    /// (`bases`); a method's first parameter is its receiver, none for a `@staticmethod`; a
    /// function has none.
    fn enter(&mut self, node: Node, k: u32, cx: &mut Cx) {
        let decorated = node.kind() == "decorated_definition";
        let def = if decorated {
            match node.child_by_field_name("definition") {
                Some(d) => d,
                None => return,
            }
        } else {
            node
        };
        cx.receiver = (0, 0);
        match self.symbols[k as usize].kind {
            "class" => {
                cx.class = Some(k);
                let mut bases = Vec::new();
                if let Some(list) = def.child_by_field_name("superclasses") {
                    let mut c = list.walk();
                    for b in list.named_children(&mut c) {
                        let b = match b.kind() {
                            "comment" | "keyword_argument" => continue,
                            "subscript" => b.child_by_field_name("value").unwrap_or(b),
                            _ => b,
                        };
                        let name = match b.kind() {
                            "identifier" | "attribute" => self.chain(b).map(|s| s.join(".")),
                            _ => None,
                        };
                        match name.filter(|n| !n.is_empty()) {
                            Some(n) if n == "object" => {}
                            Some(n) => bases.push(n),
                            None => bases.push("?".to_string()),
                        }
                    }
                }
                if !bases.is_empty() {
                    self.bases.insert(k, bases);
                }
            }
            "method" => {
                let stat = decorated && {
                    let mut c = node.walk();
                    node.named_children(&mut c).any(|d| {
                        d.kind() == "decorator"
                            && d.named_child(0)
                                .is_some_and(|e| self.text(e) == "staticmethod")
                    })
                };
                let first = def
                    .child_by_field_name("parameters")
                    .and_then(|p| parameter_names(p).into_iter().next());
                if !stat && let Some(p) = first {
                    cx.receiver = (p.start_byte(), p.end_byte());
                }
            }
            _ => cx.class = None,
        }
    }

    /// `super().m` (the attribute `node`) in a class: a reference to its member `m`.
    fn super_member(&mut self, node: Node, cx: Cx) {
        let Some(class) = cx.class else { return };
        let (Some(object), Some(member)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("attribute"),
        ) else {
            return;
        };
        if object.kind() == "call"
            && object
                .child_by_field_name("function")
                .is_some_and(|f| f.kind() == "identifier" && self.text(f) == "super")
        {
            let member = self.text(member);
            self.refs
                .push((cx.owner, node.start_byte(), Ref::Super(class, member)));
        }
    }

    fn walk(&mut self, root: Node) {
        let top = Cx {
            owner: None,
            scope: (0, usize::MAX),
            pattern: false,
            sees: (0, 0),
            hole: (0, 0),
            parent: usize::MAX,
            comp: ((0, 0), (0, 0)),
            receiver: (0, 0),
            class: None,
        };
        let mut stack: Vec<(Node, Cx)> = vec![(root, top)];
        while let Some((node, mut cx)) = stack.pop() {
            let symbol = self.owners.get(&node.id()).copied();
            if let Some(k) = symbol {
                cx.owner = symbol;
                self.enter(node, k, &mut cx);
            }
            let kind = node.kind();
            if kind == "call"
                && let Some(f) = node.child_by_field_name("function")
                && f.kind() == "attribute"
            {
                self.called.insert(f.id());
            }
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
                        self.declare_in(cx, name);
                    } else {
                        self.refs
                            .push((cx.owner, node.start_byte(), Ref::Name(name)));
                    }
                }
                "dotted_name" => self.dotted_ref(node, cx),
                // An attribute is read from its object, also in an assignment's target.
                "attribute" => match self.chain(node) {
                    Some(segs) => {
                        let called = segs.len() == 2 && self.called.contains(&node.id());
                        if segs.len() > 1
                            && let Some(class) = cx.class
                            && cx.receiver.0 < cx.receiver.1
                            && self.src.get(cx.receiver.0..cx.receiver.1)
                                == Some(segs[0].as_bytes())
                        {
                            self.refs.push((
                                cx.owner,
                                node.start_byte(),
                                Ref::Receiver(class, segs[1].clone(), called),
                            ));
                        }
                        if !segs.is_empty() {
                            self.refs
                                .push((cx.owner, node.start_byte(), Ref::Chain(segs, called)));
                        }
                    }
                    None => {
                        self.super_member(node, cx);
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
                // `del x` unbinds a name, it does not use it; `del x.y` and `del x[k]` read `x`
                // (sixth audit P8).
                "delete_statement" => {
                    let mut targets = kids(node);
                    if let [(_, list)] = targets.as_slice()
                        && list.kind() == "expression_list"
                    {
                        targets = kids(*list);
                    }
                    for (_, t) in targets.into_iter().rev() {
                        if t.kind() != "identifier" {
                            stack.push((t, cx.expression()));
                        }
                    }
                }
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
            && !self.owners.contains_key(&cx.parent)
            && let Some(name) = node.child_by_field_name("name")
        {
            let name = self.text(name);
            self.declare(cx.owner, name, (node.start_byte(), cx.scope.1));
        }
        let mut inner = cx;
        if definition || kind == "lambda" {
            inner.scope = range;
        }
        // A class nested in a function has its own `self`; a nested function or lambda keeps
        // the method's unless a parameter of its own declares the name.
        if !symbol && !self.owners.contains_key(&cx.parent) && cx.receiver.0 < cx.receiver.1 {
            if kind == "class_definition" {
                inner.receiver = (0, 0);
                inner.class = None;
            } else if (kind == "function_definition" || kind == "lambda")
                && let Some(params) = node.child_by_field_name("parameters")
            {
                let name = self.src.get(cx.receiver.0..cx.receiver.1);
                if parameter_names(params)
                    .iter()
                    .any(|p| self.src.get(p.start_byte()..p.end_byte()) == name)
                {
                    inner.receiver = (0, 0);
                }
            }
        }
        let mut cx = cx;
        if matches!(
            kind,
            "list_comprehension"
                | "set_comprehension"
                | "dictionary_comprehension"
                | "generator_expression"
        ) {
            // The first `for` clause's iterable runs in the enclosing scope.
            let first = kids(node)
                .into_iter()
                .find(|(_, c)| c.kind() == "for_in_clause")
                .and_then(|(_, c)| c.child_by_field_name("right"))
                .map_or((0, 0), |r| (r.start_byte(), r.end_byte()));
            cx.comp = (range, first);
        }
        cx.parent = node.id();
        inner.parent = node.id();
        inner.comp = cx.comp;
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
                // A comprehension's variables are seen inside the comprehension but its first
                // iterable.
                ("for_in_clause", Some("left")) => Cx {
                    hole: cx.comp.1,
                    ..cx.declaring(cx.comp.0)
                },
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
            // The statement loads the submodule `a/b.py` even when `a/__init__.py` binds `b` to
            // something else, which the binding's own specifier then names (sixth audit X6).
            let statement = (path.len() > 1).then(|| format!("{STATEMENT}{spec}"));
            self.modules.insert(path.clone());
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
            if let Some(statement) = statement {
                self.edge(&statement);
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
        // The bindings' owners and names, so that each chain gets its binding once per owner.
        let mut by_local: HashSet<(Option<u32>, String)> = self
            .uses
            .bindings
            .iter()
            .map(|b| (b.owner, b.local.clone()))
            .collect();
        // Per class (by position), the names of its methods.
        let methods = super::methods_by_class(self.symbols);
        // The file's top-level classes by name, the first of each.
        let mut classes: HashMap<&str, u32> = HashMap::new();
        for (c, class) in self.symbols.iter().enumerate() {
            if class.kind == "class" && class.parent.is_none() {
                classes.entry(class.name.as_str()).or_insert(c as u32);
            }
        }
        let declares = |class: &str, m: &str| {
            classes
                .get(class)
                .is_some_and(|c| methods.get(c).is_some_and(|n| n.contains(m)))
        };
        let mut out: Vec<Use> = Vec::new();
        // The classes with a base the file knows (a binding, the head of one or of an
        // `import` chain, a top-level name of the file, or any name a glob import could give):
        // their bases, in order, and the members they may inherit are stored (decision 0070).
        let mut based: HashSet<u32> = HashSet::new();
        for (&class, list) in &self.bases {
            let knows = |b: &String| {
                let head = b.split('.').next().unwrap_or(b);
                bound.contains(b)
                    || bound.contains(head)
                    || items.contains(b.as_str())
                    || self.heads.contains_key(&(None, head.to_string()))
                    || (self.glob && b != "?" && !BUILTINS.contains(&b.as_str()))
            };
            if !list.iter().any(knows) {
                continue;
            }
            based.insert(class);
            for (i, b) in list.iter().enumerate() {
                out.push(Use {
                    owner: Some(class),
                    name: b.clone(),
                    member: Some(format!("{BASE}{i}")),
                });
            }
        }
        let refs = std::mem::take(&mut self.refs);
        let declared = std::mem::take(&mut self.declared);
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
                // A method the class declares; one it does not, called, when it has a base the
                // file knows (inherited, decision 0070).
                Ref::Receiver(class, m, called) => {
                    if methods.get(&class).is_some_and(|n| n.contains(m.as_str()))
                        || (called && based.contains(&class))
                    {
                        out.push(Use {
                            owner,
                            name: RECEIVER.into(),
                            member: Some(m),
                        });
                    }
                }
                // Looked up along the class's bases by the graph, whatever the member.
                Ref::Super(class, m) => {
                    if based.contains(&class) {
                        out.push(Use {
                            owner,
                            name: SUPER.into(),
                            member: Some(m),
                        });
                    }
                }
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
                Ref::Chain(segs, called) => {
                    let head = segs[0].as_str();
                    if hidden(head) {
                        continue;
                    }
                    // An `import` inside the symbol binds for it alone (sixth audit P5).
                    let (module, scope) = match self.heads.get(&(owner, head.to_string())) {
                        Some(m) => (Some(m), owner),
                        None => (self.heads.get(&(None, head.to_string())), None),
                    };
                    if let Some(module) = module {
                        let mut full = module.clone();
                        full.extend(segs[1..].iter().cloned());
                        // The module part: the longest module path an `import` names that the
                        // chain starts with.
                        let known_len = (1..=full.len())
                            .rev()
                            .find(|&l| self.modules.contains(&full[..l]))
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
                        if by_local.insert((scope, local.clone())) {
                            let spec = full[..=end].join(".");
                            let imported = full[end].clone();
                            self.edge(&spec);
                            self.uses.bindings.push(Binding {
                                local: local.clone(),
                                imported,
                                spec,
                                owner: scope,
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
                        // use of its member. A class of the file: of its method (decision
                        // 0069), or, called, of a method it may inherit (decision 0070).
                        let inherits = called
                            && !bound.contains(head)
                            && classes.get(head).is_some_and(|c| based.contains(c));
                        if bound.contains(head) || declares(head, &segs[1]) || inherits {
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
