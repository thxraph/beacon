//! Imports and uses of a Rust file, from the blob alone (decision 0041): its `use` declarations,
//! `mod name;` declarations and module paths written in its items as bindings with a module
//! path as specifier (`crate::a::B`, relative paths rewritten from the file's own module), its
//! `use` declarations with a visibility as exports, per symbol the names it refers to, and its
//! `#[cfg(test)]` items. A path's specifier is cut after the item it names: the first segment
//! after its root that starts with an uppercase letter (`crate::a::Kind::A` names `Kind`), else
//! its last; whether that last segment is a module or an item is the resolver's to say.

use super::rust::{self, last_segment};
use super::uses::{Binding, Export, Use, Uses};
use super::{Extracted, Symbol, node_text};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::{Node, Tree};

/// Crates whose paths get no binding and no import edge: never in a repo.
const STD: [&str; 3] = ["std", "core", "alloc"];
/// Prelude names not kept as uses when a glob import could give any name.
const PRELUDE: [&str; 12] = [
    "Box", "Clone", "Default", "Err", "None", "Ok", "Option", "Result", "Self", "Some", "String",
    "Vec",
];
/// Item kinds whose `name` is a declaration, not a use.
const ITEMS: [&str; 13] = [
    "function_item",
    "function_signature_item",
    "struct_item",
    "union_item",
    "enum_item",
    "enum_variant",
    "trait_item",
    "type_item",
    "associated_type",
    "const_item",
    "static_item",
    "mod_item",
    "macro_definition",
];

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let found = rust::symbols(tree, src);
    let mut w = Walk {
        src,
        symbols: &found.symbols,
        owners: found
            .nodes
            .iter()
            .enumerate()
            .map(|(k, &id)| (id, k as u32))
            .collect(),
        aliases: aliases(tree.root_node(), src),
        uses: Uses::default(),
        imports: Vec::new(),
        refs: Vec::new(),
        declared: HashMap::new(),
        glob: false,
    };
    w.walk(tree.root_node());
    let mut uses = w.finish();
    uses.tests = found.tests;
    let imports = std::mem::take(&mut w.imports);
    Extracted {
        symbols: found.symbols,
        imports,
        uses,
    }
}

/// `extern crate a as b;` at the top of the file: `b` stands for `a` (`self` for the crate).
fn aliases(root: Node, src: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut cursor = root.walk();
    for n in root.named_children(&mut cursor) {
        if n.kind() == "extern_crate_declaration"
            && let (Some(name), Some(alias)) = (
                n.child_by_field_name("name"),
                n.child_by_field_name("alias"),
            )
        {
            out.insert(node_text(src, alias), node_text(src, name));
        }
    }
    out
}

/// A reference found in an item, before it is checked against the file's names.
enum Ref {
    Name(String),
    /// A path whose first segment is a name: its segments.
    Path(Vec<String>),
    /// A path from `crate`, `self`, `super` or `::`, relative ones rewritten from the file's
    /// module: its segments.
    Rooted(Vec<String>),
}

/// Where a node sits.
#[derive(Clone)]
struct Cx {
    owner: Option<u32>,
    /// The inline modules it is in, outermost first.
    mods: Rc<Vec<String>>,
    /// Inside a block: a `use` there binds for its owner alone.
    in_body: bool,
    /// In a pattern: a name is declared, not used.
    pattern: bool,
}

struct Walk<'s> {
    src: &'s [u8],
    symbols: &'s [Symbol],
    /// A symbol's node id to its position.
    owners: HashMap<usize, u32>,
    aliases: HashMap<String, String>,
    uses: Uses,
    imports: Vec<String>,
    refs: Vec<(Option<u32>, Ref)>,
    /// Per owner, the names declared inside it.
    declared: HashMap<Option<u32>, HashSet<String>>,
    /// Whether a glob import other than of the file's own module could give any name.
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

/// The segments of a plain path (`a::b::C`, `crate::x`, `::k::y`, a lone name), or `None` for
/// anything else (generic arguments, `<T as Trait>::x`). A loop: paths can nest deep.
fn segments(node: Node, src: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut n = node;
    loop {
        match n.kind() {
            "scoped_identifier" | "scoped_type_identifier" => {
                out.push(node_text(src, n.child_by_field_name("name")?));
                match n.child_by_field_name("path") {
                    Some(p) => n = p,
                    None => {
                        out.push(String::new());
                        break;
                    }
                }
            }
            "identifier" | "type_identifier" | "crate" | "self" | "super" => {
                out.push(node_text(src, n));
                break;
            }
            _ => return None,
        }
    }
    out.reverse();
    Some(out)
}

/// `segs` with `self` and `super` rewritten from the file's own module, given the inline
/// modules `mods` the path is written in: `self::x` in `mod m` is `self::m::x`, `super::x` there
/// is `self::x`.
fn normalize(segs: Vec<String>, mods: &[String]) -> Vec<String> {
    match segs.first().map(String::as_str) {
        Some("self") => ["self".to_string()]
            .into_iter()
            .chain(mods.iter().cloned())
            .chain(segs.into_iter().skip(1))
            .collect(),
        Some("super") => {
            let ups = segs.iter().take_while(|s| *s == "super").count();
            let rest = segs.iter().skip(ups).cloned();
            if ups <= mods.len() {
                ["self".to_string()]
                    .into_iter()
                    .chain(mods[..mods.len() - ups].iter().cloned())
                    .chain(rest)
                    .collect()
            } else {
                std::iter::repeat_n("super".to_string(), ups - mods.len())
                    .chain(rest)
                    .collect()
            }
        }
        _ => segs,
    }
}

/// The index of the segment a path names its item by: the first after its root that starts
/// with an uppercase letter, else the last.
fn item_at(segs: &[String]) -> usize {
    let root = match segs[0].as_str() {
        "" => 2,
        _ => segs
            .iter()
            .take_while(|s| matches!(s.as_str(), "crate" | "self" | "super"))
            .count(),
    };
    segs.iter()
        .enumerate()
        .skip(root)
        .find(|(_, s)| s.starts_with(|c: char| c.is_ascii_uppercase()))
        .map_or(segs.len() - 1, |(i, _)| i)
}

impl Walk<'_> {
    fn text(&self, node: Node) -> String {
        node_text(self.src, node)
    }

    fn declare(&mut self, owner: Option<u32>, name: String) {
        self.declared.entry(owner).or_default().insert(name);
    }

    fn edge(&mut self, spec: &str) {
        if !self.imports.iter().any(|i| i == spec) {
            self.imports.push(spec.to_string());
        }
    }

    /// `segs` with an `extern crate` alias of its first segment replaced; `None` for a path of
    /// the standard crates.
    fn unalias(&self, mut segs: Vec<String>) -> Option<Vec<String>> {
        if let Some(real) = self.aliases.get(&segs[0]) {
            if real == "self" {
                segs[0] = "crate".to_string();
            } else {
                segs[0] = real.clone();
                segs.insert(0, String::new());
            }
        }
        let first = if segs[0].is_empty() {
            &segs[1]
        } else {
            &segs[0]
        };
        (!STD.contains(&first.as_str())).then_some(segs)
    }

    fn walk(&mut self, root: Node) {
        let top = Cx {
            owner: None,
            mods: Rc::new(Vec::new()),
            in_body: false,
            pattern: false,
        };
        let mut stack: Vec<(Node, Cx)> = vec![(root, top)];
        while let Some((node, mut cx)) = stack.pop() {
            if let Some(&k) = self.owners.get(&node.id()) {
                cx.owner = Some(k);
            }
            let kind = node.kind();
            match kind {
                "line_comment"
                | "block_comment"
                | "attribute_item"
                | "inner_attribute_item"
                | "string_literal"
                | "raw_string_literal"
                | "char_literal"
                | "visibility_modifier"
                | "macro_definition"
                | "extern_crate_declaration"
                | "lifetime"
                | "label"
                | "primitive_type"
                | "field_identifier"
                | "self_parameter"
                | "self"
                | "crate"
                | "super" => {}
                "use_declaration" => self.use_declaration(node, &cx),
                "mod_item" if node.child_by_field_name("body").is_none() => {
                    if let Some(name) = node.child_by_field_name("name") {
                        let name = self.text(name);
                        let mut segs = vec!["self".to_string()];
                        segs.extend(cx.mods.iter().cloned());
                        segs.push(name.clone());
                        self.bind(segs, name, None);
                    }
                }
                "macro_invocation" => {
                    if let Some(m) = node.child_by_field_name("macro") {
                        self.reference(m, &cx);
                    }
                    let mut c = node.walk();
                    let trees: Vec<Node> = node
                        .named_children(&mut c)
                        .filter(|n| n.kind() == "token_tree")
                        .collect();
                    for t in trees {
                        self.tokens(t, &cx);
                    }
                }
                "identifier" | "shorthand_field_identifier" if cx.pattern => {
                    let name = self.text(node);
                    self.declare(cx.owner, name);
                }
                "identifier"
                | "type_identifier"
                | "scoped_identifier"
                | "scoped_type_identifier" => {
                    if !self.reference(node, &cx) {
                        // Not a plain path: its prefix holds the names (`Vec::<T>::new`).
                        if let Some(p) = node.child_by_field_name("path") {
                            stack.push((p, cx.clone()));
                        }
                    }
                }
                _ => {
                    let children = kids(node);
                    let symbol = self.owners.contains_key(&node.id());
                    if kind == "block" {
                        cx.in_body = true;
                    }
                    let mut inner = cx.clone();
                    if kind == "mod_item"
                        && let Some(name) = node.child_by_field_name("name")
                    {
                        let mut mods = (*cx.mods).clone();
                        mods.push(self.text(name));
                        inner.mods = Rc::new(mods);
                    }
                    // An `impl`'s header belongs to its type, when the file defines it here.
                    if kind == "impl_item"
                        && let Some(ty) = node.child_by_field_name("type")
                    {
                        let ty = last_segment(ty, self.src);
                        let here = cx.mods.last().map(String::as_str);
                        if let Some(k) = self.symbols.iter().position(|s| {
                            s.name == ty && s.parent.as_deref() == here && s.kind != "method"
                        }) {
                            inner.owner = Some(k as u32);
                        }
                    }
                    let generics = self.generics(node, inner.owner);
                    for (field, child) in children.into_iter().rev() {
                        let mut c = inner.clone();
                        match (kind, field) {
                            (_, Some("name")) if ITEMS.contains(&kind) => {
                                if !symbol && kind != "enum_variant" {
                                    let name = self.text(child);
                                    self.declare(cx.owner, name);
                                }
                                continue;
                            }
                            (_, Some("type_parameters")) => continue,
                            (
                                "let_declaration" | "parameter" | "for_expression" | "match_arm"
                                | "let_condition",
                                Some("pattern"),
                            )
                            | ("field_pattern", Some("pattern")) => c.pattern = true,
                            ("tuple_struct_pattern" | "struct_pattern", Some("type")) => {
                                c.pattern = false
                            }
                            ("field_pattern", Some("name")) => {}
                            ("closure_parameters", _) => c.pattern = child.kind() != "parameter",
                            (
                                "let_declaration" | "parameter" | "for_expression" | "match_arm"
                                | "let_condition",
                                _,
                            ) => c.pattern = false,
                            _ => {}
                        }
                        // The type parameters of an `impl` or `trait` are declared in its items.
                        if field == Some("body")
                            && !generics.is_empty()
                            && matches!(kind, "impl_item" | "trait_item")
                        {
                            for (_, item) in kids(child) {
                                if let Some(&k) = self.owners.get(&item.id()) {
                                    for g in &generics {
                                        self.declare(Some(k), g.clone());
                                    }
                                }
                            }
                        }
                        stack.push((child, c));
                    }
                }
            }
        }
    }

    /// The names an item's type parameters declare, declared for `owner`; their bounds and
    /// defaults are walked as uses.
    fn generics(&mut self, node: Node, owner: Option<u32>) -> Vec<String> {
        let Some(params) = node.child_by_field_name("type_parameters") else {
            return Vec::new();
        };
        let mut names = Vec::new();
        let mut rest = Vec::new();
        for (_, p) in kids(params) {
            match p.kind() {
                "type_parameter" | "const_parameter" => {
                    for (field, c) in kids(p) {
                        if field == Some("name") {
                            names.push(self.text(c));
                        } else {
                            rest.push(c);
                        }
                    }
                }
                "lifetime_parameter" => {}
                // An older grammar's bare parameter names.
                "type_identifier" => names.push(self.text(p)),
                _ => rest.push(p),
            }
        }
        for n in &names {
            self.declare(owner, n.clone());
        }
        let cx = Cx {
            owner,
            mods: Rc::new(Vec::new()),
            in_body: false,
            pattern: false,
        };
        for n in rest {
            self.walk_with(n, &cx);
        }
        names
    }

    /// The names and paths in `node` (a type parameter's bounds or default, which hold no
    /// item), as uses of `cx`'s owner.
    fn walk_with(&mut self, node: Node, cx: &Cx) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "identifier"
                | "type_identifier"
                | "scoped_identifier"
                | "scoped_type_identifier" => {
                    if !self.reference(n, cx)
                        && let Some(p) = n.child_by_field_name("path")
                    {
                        stack.push(p);
                    }
                }
                "lifetime" | "primitive_type" => {}
                _ => {
                    let mut c = n.walk();
                    stack.extend(n.named_children(&mut c));
                }
            }
        }
    }

    /// Records a plain name or path at `node` as a reference; false when it is no plain path.
    fn reference(&mut self, node: Node, cx: &Cx) -> bool {
        let Some(segs) = segments(node, self.src) else {
            return false;
        };
        self.path(segs, cx);
        true
    }

    fn path(&mut self, segs: Vec<String>, cx: &Cx) {
        if segs.len() == 1 {
            if !matches!(segs[0].as_str(), "self" | "crate" | "super" | "Self") {
                self.refs.push((
                    cx.owner,
                    Ref::Name(segs.into_iter().next().unwrap_or_default()),
                ));
            }
            return;
        }
        let r = match segs[0].as_str() {
            "Self" => return,
            "crate" | "self" | "super" | "" => Ref::Rooted(normalize(segs, &cx.mods)),
            _ => Ref::Path(segs),
        };
        self.refs.push((cx.owner, r));
    }

    /// The names and paths in a macro's arguments: a name or path not after a `.`.
    fn tokens(&mut self, tree: Node, cx: &Cx) {
        let mut todo = vec![tree];
        while let Some(t) = todo.pop() {
            let mut c = t.walk();
            let all: Vec<Node> = t.children(&mut c).collect();
            let path_part =
                |n: &Node| matches!(n.kind(), "identifier" | "self" | "super" | "crate");
            let mut i = 0;
            while i < all.len() {
                let k = all[i];
                if k.kind() == "token_tree" {
                    todo.push(k);
                    i += 1;
                    continue;
                }
                if !path_part(&k) {
                    i += 1;
                    continue;
                }
                let after_dot = i > 0 && all[i - 1].kind() == ".";
                let mut segs = vec![self.text(k)];
                let mut j = i + 1;
                while j + 1 < all.len() && all[j].kind() == "::" && path_part(&all[j + 1]) {
                    segs.push(self.text(all[j + 1]));
                    j += 2;
                }
                if !after_dot {
                    self.path(segs, cx);
                }
                i = j;
            }
        }
    }

    fn use_declaration(&mut self, node: Node, cx: &Cx) {
        let mut c = node.walk();
        let export = node
            .children(&mut c)
            .any(|n| n.kind() == "visibility_modifier");
        let owner = if cx.in_body { cx.owner } else { None };
        let Some(arg) = node.child_by_field_name("argument") else {
            return;
        };
        let mut todo: Vec<(Node, Vec<String>)> = vec![(arg, Vec::new())];
        while let Some((n, prefix)) = todo.pop() {
            // `a::{self as b}` is `a` as `b`.
            let joined = |p: &[String], tail: Option<Node>| -> Option<Vec<String>> {
                let mut segs = p.to_vec();
                if let Some(t) = tail {
                    segs.extend(segments(t, self.src)?);
                }
                if segs.len() > 1 && segs.last().is_some_and(|s| s == "self") {
                    segs.pop();
                }
                (!segs.is_empty()).then_some(segs)
            };
            match n.kind() {
                "scoped_use_list" => {
                    let mut p = prefix.clone();
                    match n.child_by_field_name("path") {
                        Some(path) => match segments(path, self.src) {
                            Some(s) => p.extend(s),
                            None => continue,
                        },
                        None => p.push(String::new()),
                    }
                    if let Some(list) = n.child_by_field_name("list") {
                        todo.push((list, p));
                    }
                }
                "use_list" => {
                    for (_, item) in kids(n).into_iter().rev() {
                        todo.push((item, prefix.clone()));
                    }
                }
                "use_as_clause" => {
                    let (Some(segs), Some(alias)) = (
                        joined(&prefix, n.child_by_field_name("path")),
                        n.child_by_field_name("alias"),
                    ) else {
                        continue;
                    };
                    let alias = self.text(alias);
                    self.use_path(segs, alias, owner, export, cx);
                }
                "use_wildcard" => {
                    let mut c = n.walk();
                    let path = n.children(&mut c).find(|k| !matches!(k.kind(), "::" | "*"));
                    let Some(segs) = joined(&prefix, path) else {
                        continue;
                    };
                    let Some(segs) = self.unalias(segs) else {
                        continue;
                    };
                    let segs = normalize(segs, &cx.mods);
                    if segs.len() == 1 && segs[0] == "self" {
                        continue;
                    }
                    let spec = segs.join("::");
                    self.edge(&spec);
                    self.uses.bindings.push(Binding {
                        local: "*".into(),
                        imported: "*".into(),
                        spec: spec.clone(),
                        owner,
                    });
                    if export {
                        self.uses.exports.push(Export {
                            name: "*".into(),
                            target: "*".into(),
                            spec: Some(spec),
                        });
                    }
                    self.glob = true;
                }
                "self" => {
                    if let Some(local) = prefix.last().cloned() {
                        self.use_path(prefix, local, owner, export, cx);
                    }
                }
                _ => {
                    let Some(segs) = joined(&prefix, Some(n)) else {
                        continue;
                    };
                    let local = segs.last().cloned().unwrap_or_default();
                    self.use_path(segs, local, owner, export, cx);
                }
            }
        }
    }

    /// A `use` of the path `segs` under the name `local`.
    fn use_path(
        &mut self,
        segs: Vec<String>,
        local: String,
        owner: Option<u32>,
        export: bool,
        cx: &Cx,
    ) {
        let Some(segs) = self.unalias(segs) else {
            return;
        };
        let segs = normalize(segs, &cx.mods);
        if segs.len() == 1 && matches!(segs[0].as_str(), "self" | "crate" | "super") {
            return;
        }
        // `use a::Trait as _` brings the trait's methods only: the file is imported, no name is
        // bound.
        if local == "_" {
            let at = item_at(&segs);
            self.edge(&segs[..=at].join("::"));
            return;
        }
        let (spec, imported) = self.bind(segs, local.clone(), owner);
        if export {
            self.uses.exports.push(Export {
                name: local,
                target: imported,
                spec: Some(spec),
            });
        }
    }

    /// A binding of `local` to the item the path `segs` names, with its import edge; its
    /// specifier and imported name.
    fn bind(&mut self, segs: Vec<String>, local: String, owner: Option<u32>) -> (String, String) {
        let at = item_at(&segs);
        let spec = segs[..=at].join("::");
        let imported = segs[at].clone();
        self.edge(&spec);
        self.uses.bindings.push(Binding {
            local,
            imported: imported.clone(),
            spec: spec.clone(),
            owner,
        });
        (spec, imported)
    }

    /// The uses that name a binding or an item of the file (any name, when a glob import could
    /// give it), each path from a root or from a name the file does not know getting a binding
    /// of its own, named by its specifier. Each (owner, name, member) once, sorted.
    fn finish(&mut self) -> Uses {
        let modules: HashSet<&str> = self
            .symbols
            .iter()
            .filter(|s| s.kind == "module")
            .map(|s| s.name.as_str())
            .collect();
        let items: HashSet<String> = self
            .symbols
            .iter()
            .filter(|s| {
                s.kind != "method" && s.parent.as_deref().is_none_or(|p| modules.contains(p))
            })
            .map(|s| s.name.clone())
            .collect();
        let bound: HashSet<String> = self
            .uses
            .bindings
            .iter()
            .filter(|b| b.local != "*")
            .map(|b| b.local.clone())
            .collect();
        let refs = std::mem::take(&mut self.refs);
        let mut out: Vec<Use> = Vec::new();
        for (owner, r) in refs {
            let declared = |n: &str| self.declared.get(&owner).is_some_and(|d| d.contains(n));
            let known = |n: &str| bound.contains(n) || items.contains(n);
            let open = |n: &str| self.glob && !PRELUDE.contains(&n);
            let segs = match r {
                Ref::Name(n) => {
                    let itself = owner.is_some_and(|k| {
                        let s = &self.symbols[k as usize];
                        s.name == n && s.kind != "method" && !bound.contains(&n)
                    });
                    if !declared(&n) && !itself && (known(&n) || open(&n)) {
                        out.push(Use {
                            owner,
                            name: n,
                            member: None,
                        });
                    }
                    continue;
                }
                Ref::Path(segs) => {
                    if declared(&segs[0]) {
                        continue;
                    }
                    let lower = segs[0].starts_with(|c: char| !c.is_ascii_uppercase());
                    if known(&segs[0]) || (!lower && open(&segs[0])) {
                        out.push(Use {
                            owner,
                            name: segs[0].clone(),
                            member: Some(segs[1].clone()),
                        });
                        // A lowercase name the file knows may also be a crate's or a module's
                        // (`beacon::` beside a helper `fn beacon`): the path gets its own binding
                        // too, and the one that resolves wins.
                        if !lower {
                            continue;
                        }
                    }
                    if !lower {
                        continue;
                    }
                    match self.unalias(segs) {
                        Some(s) => s,
                        None => continue,
                    }
                }
                Ref::Rooted(segs) => match self.unalias(segs) {
                    Some(s) => s,
                    None => continue,
                },
            };
            let at = item_at(&segs);
            let spec = segs[..=at].join("::");
            if !self
                .uses
                .bindings
                .iter()
                .any(|b| b.owner.is_none() && b.local == spec)
            {
                self.bind(segs[..=at].to_vec(), spec.clone(), None);
            }
            out.push(Use {
                owner,
                name: spec,
                member: None,
            });
        }
        out.sort();
        out.dedup();
        let mut uses = std::mem::take(&mut self.uses);
        uses.uses = out;
        uses
    }
}
