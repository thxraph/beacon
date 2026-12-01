//! Imports and uses of a Rust file, from the blob alone (decision 0041): its `use` declarations,
//! `mod name;` declarations and module paths written in its items as bindings with a module
//! path as specifier (`crate::a::B`, relative paths rewritten from the file's own module), its
//! `use` declarations with a visibility as exports, per symbol the names it refers to, and its
//! `#[cfg(test)]` items. A path's specifier is cut after the item it names: the first segment
//! after its root that starts with an uppercase letter (`crate::a::Kind::A` names `Kind`), else
//! its last; whether that last segment is a module or an item is the resolver's to say. A use
//! keeps the segment after that item as its member (`crate::a::Kind::new` is `crate::a::Kind`
//! with member `new`). Inside an item of an `impl` or `trait` block, `self.m()`, `Self::m` and
//! `<Self as Trait>::m` are uses of the member `m` of the receiver (`uses::RECEIVER`), and the
//! items of an `impl` whose type is a path get a binding of it named by the receiver (decision
//! 0069). The trait of an `impl Trait for Type` and a trait's bounds are bases (`uses::BASE`) of
//! the type and the trait, through which the graph reaches a trait's items (decision 0070).

use super::rust::{self, last_segment};
use super::uses::{BASE, Binding, Export, RECEIVER, Use, Uses};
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
/// Most segments of a path, or of a `use` tree from its root to a leaf, read; a longer one is
/// left out, and inline modules nested deeper are taken for the one at this depth. Real paths
/// have a handful; without a bound a generated 8,000-deep `use` tree cost quadratic time and
/// storage (fifth audit U7).
const MAX_SEGMENTS: usize = 32;
/// Nodes that bound where a name declared inside them is seen: a block, a function, a closure,
/// a match arm, and the expressions whose patterns bind for their body (`if let`, `while let`,
/// `for`).
const SCOPES: [&str; 7] = [
    "block",
    "function_item",
    "closure_expression",
    "match_arm",
    "if_expression",
    "while_expression",
    "for_expression",
];
/// Attributes whose arguments name no item: lints (`clippy::…` is no module path), `cfg`
/// predicates and docs.
const PLAIN_ATTRIBUTES: [&str; 8] = [
    "allow", "warn", "deny", "forbid", "expect", "cfg", "doc", "must_use",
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
        edges: HashSet::new(),
        refs: Vec::new(),
        declared: HashMap::new(),
        glob: false,
        impl_paths: Vec::new(),
        traits: Vec::new(),
    };
    w.walk(tree.root_node());
    let mut uses = w.finish();
    uses.tests = found.tests;
    if found.whole_file {
        uses.tests.push(super::uses::WHOLE_FILE);
    }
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
    /// A single word in an attribute's arguments (`long`, `skip`, `test`): a use only when an
    /// explicit binding gives it (`#[derive(Kind)]` after `use a::Kind`), never through a glob
    /// or as an item of the file (fifth audit V6).
    Bound(String),
    /// A member of the receiver of an `impl` or `trait` item: `self.m()`, `Self::m`.
    Receiver(String),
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
    /// The bytes of the innermost scope (`SCOPES`) it is in.
    scope: (usize, usize),
    /// In a pattern, the bytes where the names it declares are seen.
    sees: (usize, usize),
    /// Whether it is the body of an `impl`, `trait` or inline `mod`.
    items_body: bool,
    /// Whether it is an item directly in such a body: not seen by its plain name around it
    /// (fifth audit V10).
    in_items: bool,
    /// Whether it is the body of an `impl` or `trait` at item level.
    impl_body: bool,
    /// Whether it is an item directly in such a body.
    in_impl: bool,
    /// Whether `self` and `Self` stand for the type of the `impl` or `trait` block holding its
    /// owner: in an item of such a block, outside a nested function, `impl`, `trait` or module.
    receiver: bool,
}

/// A name declared inside a symbol: the bytes where it hides a use of that name, and whether it
/// also hides a path's first segment (a type parameter or a nested item can head a path; a
/// local variable never does).
struct Declared {
    from: usize,
    to: usize,
    heads: bool,
}

/// An `impl` whose type is written as a path: its items (by position), the path's segments and
/// the inline modules it is written in.
type ImplPath = (Vec<u32>, Vec<String>, Rc<Vec<String>>);

struct Walk<'s> {
    src: &'s [u8],
    symbols: &'s [Symbol],
    /// A symbol's node id to its position.
    owners: HashMap<usize, u32>,
    aliases: HashMap<String, String>,
    uses: Uses,
    imports: Vec<String>,
    /// `imports`, to add each once without a scan.
    edges: HashSet<String>,
    /// Each reference with its owner and the byte it starts at.
    refs: Vec<(Option<u32>, usize, Ref)>,
    /// Per owner and name, where the name is declared inside it (fifth audit U1: a declaration
    /// hides only the plain uses after it in its scope, never a path's head).
    declared: HashMap<Option<u32>, HashMap<String, Vec<Declared>>>,
    /// Whether a glob import other than of the file's own module could give any name.
    glob: bool,
    /// Each `impl` whose type is written as a path (`impl api::User`).
    impl_paths: Vec<ImplPath>,
    /// Each trait an `impl` implements or a trait extends (decision 0070): the symbol it is a
    /// base of (by position: the block's first item, else the type the file defines there; the
    /// trait), the trait's path and the inline modules it is written in.
    traits: Vec<(u32, Vec<String>, Rc<Vec<String>>)>,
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
/// anything else (generic arguments, `<T as Trait>::x`); none at all for a path longer than
/// `MAX_SEGMENTS`, which is left out. A loop: paths can nest deep.
fn segments(node: Node, src: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut n = node;
    loop {
        if out.len() > MAX_SEGMENTS {
            return Some(Vec::new());
        }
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
    let root = match segs.first().map_or("", String::as_str) {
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
        .map_or(segs.len().saturating_sub(1), |(i, _)| i)
}

/// The segments of an `impl`'s type written as a path of two or more segments (`api::User`,
/// `crate::shop::Cart<T>`), its generics and references aside; `None` for any other type.
fn impl_path(mut ty: Node, src: &[u8]) -> Option<Vec<String>> {
    while matches!(
        ty.kind(),
        "generic_type" | "reference_type" | "pointer_type"
    ) && let Some(inner) = ty.child_by_field_name("type")
    {
        ty = inner;
    }
    if ty.kind() != "scoped_type_identifier" {
        return None;
    }
    segments(ty, src).filter(|s| s.len() > 1)
}

/// The segments of a trait as an `impl` or a trait's bounds write it (`Priced`, `a::Priced`,
/// `From<User>`), its generics aside; `None` for anything else (`?Sized`, a lifetime, `for<'a>
/// Fn(&'a T)`).
fn trait_path(mut tr: Node, src: &[u8]) -> Option<Vec<String>> {
    if tr.kind() == "generic_type" {
        tr = tr.child_by_field_name("type")?;
    }
    if !matches!(tr.kind(), "type_identifier" | "scoped_type_identifier") {
        return None;
    }
    segments(tr, src).filter(|s| !s.is_empty())
}

impl Walk<'_> {
    fn text(&self, node: Node) -> String {
        node_text(self.src, node)
    }

    /// `name` declared inside `owner`, hiding its uses in the bytes `seen` (and a path's head
    /// with `heads`).
    fn declare(&mut self, owner: Option<u32>, name: String, seen: (usize, usize), heads: bool) {
        self.declared
            .entry(owner)
            .or_default()
            .entry(name)
            .or_default()
            .push(Declared {
                from: seen.0,
                to: seen.1,
                heads,
            });
    }

    fn edge(&mut self, spec: &str) {
        if self.edges.insert(spec.to_string()) {
            self.imports.push(spec.to_string());
        }
    }

    /// `segs` with an `extern crate` alias of its first segment replaced; `None` for a path of
    /// the standard crates, and for a degenerate one (`::` alone, from `use ::{*};`: fifth audit
    /// U2).
    fn unalias(&self, mut segs: Vec<String>) -> Option<Vec<String>> {
        if segs.is_empty() || (segs[0].is_empty() && segs.len() < 2) {
            return None;
        }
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
            scope: (0, usize::MAX),
            sees: (0, 0),
            items_body: false,
            in_items: false,
            impl_body: false,
            in_impl: false,
            receiver: false,
        };
        let mut stack: Vec<(Node, Cx)> = vec![(root, top)];
        while let Some((node, mut cx)) = stack.pop() {
            if let Some(&k) = self.owners.get(&node.id()) {
                cx.owner = Some(k);
                cx.receiver = cx.in_impl;
            }
            let kind = node.kind();
            match kind {
                "attribute_item" => self.attribute(node, &cx, &mut stack),
                "line_comment"
                | "block_comment"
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
                        self.tokens(t, &cx, false);
                    }
                }
                "identifier" | "shorthand_field_identifier" if cx.pattern => {
                    let name = self.text(node);
                    self.declare(cx.owner, name, cx.sees, false);
                }
                "identifier"
                | "type_identifier"
                | "scoped_identifier"
                | "scoped_type_identifier" => {
                    if !self.reference(node, &cx) {
                        // Not a plain path: its prefix holds the names (`Vec::<T>::new`).
                        if let Some(p) = node.child_by_field_name("path") {
                            self.qualified(node, p, &cx);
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
                    // `self.m()` and `self.m::<T>()`.
                    if kind == "call_expression" && cx.receiver {
                        self.receiver_call(node, &cx);
                    }
                    let mut inner = cx.clone();
                    inner.in_items = kind == "declaration_list" && cx.items_body;
                    inner.in_impl = kind == "declaration_list" && cx.impl_body;
                    inner.items_body = false;
                    inner.impl_body = false;
                    // A nested function, `impl`, `trait` or module has its own `self` or none.
                    if matches!(kind, "impl_item" | "trait_item" | "mod_item")
                        || (kind == "function_item" && !symbol)
                    {
                        inner.receiver = false;
                    }
                    if SCOPES.contains(&kind) {
                        // An `if let` binds for its block (and the later conditions of a let
                        // chain), not for its `else` (fifth audit V4).
                        let end = match node.child_by_field_name("consequence") {
                            Some(block) if kind == "if_expression" => block.end_byte(),
                            _ => node.end_byte(),
                        };
                        inner.scope = (node.start_byte(), end);
                    }
                    if kind == "mod_item"
                        && cx.mods.len() < MAX_SEGMENTS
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
                        let segs = impl_path(ty, self.src);
                        let ty = last_segment(ty, self.src);
                        let here = cx.mods.last().map(String::as_str);
                        let defined = self.symbols.iter().position(|s| {
                            s.name == ty && s.parent.as_deref() == here && s.kind != "method"
                        });
                        if let Some(k) = defined {
                            inner.owner = Some(k as u32);
                        }
                        // `impl Trait for Type` at item level: the trait is a base of the
                        // block's type, recorded on its first item, else on the type when the
                        // file defines it here under a plain name (decision 0070).
                        if !cx.in_body
                            && let Some(tr) = node.child_by_field_name("trait")
                            && let Some(path) = trait_path(tr, self.src)
                        {
                            let first = node.child_by_field_name("body").and_then(|b| {
                                kids(b)
                                    .into_iter()
                                    .find_map(|(_, item)| self.owners.get(&item.id()).copied())
                            });
                            let ty = defined.filter(|_| segs.is_none()).map(|k| k as u32);
                            if let Some(k) = first.or(ty) {
                                self.traits.push((k, path, cx.mods.clone()));
                            }
                        }
                        // The items of an `impl` of a path, at item level: their type is the
                        // path's, not whatever its last segment names in the file.
                        if let Some(segs) = segs.filter(|_| !cx.in_body)
                            && let Some(body) = node.child_by_field_name("body")
                        {
                            let items: Vec<u32> = kids(body)
                                .into_iter()
                                .filter_map(|(_, item)| self.owners.get(&item.id()).copied())
                                .collect();
                            if !items.is_empty() {
                                self.impl_paths.push((items, segs, cx.mods.clone()));
                            }
                        }
                    }
                    // `trait Sub: Super + …`: each trait bound is a base of the trait.
                    if kind == "trait_item"
                        && symbol
                        && !cx.in_body
                        && let Some(k) = cx.owner
                        && let Some(bounds) = node.child_by_field_name("bounds")
                    {
                        for (_, b) in kids(bounds) {
                            if let Some(path) = trait_path(b, self.src) {
                                self.traits.push((k, path, cx.mods.clone()));
                            }
                        }
                    }
                    let generics = self.generics(node, inner.owner);
                    // The symbol of the item after each child, for an attribute's paths.
                    let mut next_item: Option<u32> = None;
                    for (field, child) in children.into_iter().rev() {
                        let mut c = inner.clone();
                        c.items_body = field == Some("body")
                            && matches!(kind, "impl_item" | "trait_item" | "mod_item");
                        c.impl_body = field == Some("body")
                            && matches!(kind, "impl_item" | "trait_item")
                            && !cx.in_body;
                        match child.kind() {
                            // The paths in an outer attribute are uses of the item it is on,
                            // its sibling in the tree (fifth audit V6).
                            "attribute_item" => c.owner = next_item.or(c.owner),
                            "line_comment" | "block_comment" => {}
                            _ => next_item = self.owners.get(&child.id()).copied(),
                        }
                        match (kind, field) {
                            (_, Some("name")) if ITEMS.contains(&kind) => {
                                // An item nested in a body is seen all through its block; one
                                // in an `impl`, `trait` or `mod` body there is not seen by its
                                // plain name (fifth audit V10).
                                if !symbol && kind != "enum_variant" && !cx.in_items {
                                    let name = self.text(child);
                                    self.declare(cx.owner, name, cx.scope, true);
                                }
                                continue;
                            }
                            (_, Some("type_parameters")) => continue,
                            // Where a pattern's names are seen: after the `let`, the parameter or
                            // the `if let` condition to the end of the scope holding it (an `if
                            // let`'s block); in a `for` body; from a match arm's guard, else
                            // after its pattern, to the arm's end.
                            (
                                "let_declaration" | "parameter" | "let_condition",
                                Some("pattern"),
                            ) => {
                                c.pattern = true;
                                c.sees = (node.end_byte(), inner.scope.1);
                            }
                            ("for_expression", Some("pattern")) => {
                                c.pattern = true;
                                let from = node
                                    .child_by_field_name("body")
                                    .map_or(node.end_byte(), |b| b.start_byte());
                                c.sees = (from, node.end_byte());
                            }
                            ("match_arm", Some("pattern")) => {
                                c.pattern = true;
                                // The guard sees the arm's bindings (fifth audit V5).
                                let from = child
                                    .child_by_field_name("condition")
                                    .map_or(child.end_byte(), |g| g.start_byte());
                                c.sees = (from, node.end_byte());
                            }
                            // A match arm's guard is an expression.
                            ("match_pattern", Some("condition")) => c.pattern = false,
                            ("field_pattern", Some("pattern")) => c.pattern = true,
                            ("tuple_struct_pattern" | "struct_pattern", Some("type")) => {
                                c.pattern = false
                            }
                            ("field_pattern", Some("name")) => {}
                            ("closure_parameters", _) => {
                                c.pattern = child.kind() != "parameter";
                                c.sees = (node.end_byte(), inner.scope.1);
                            }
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
                                        self.declare(Some(k), g.clone(), (0, usize::MAX), true);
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
            self.declare(owner, n.clone(), (0, usize::MAX), true);
        }
        let cx = Cx {
            owner,
            mods: Rc::new(Vec::new()),
            in_body: false,
            pattern: false,
            scope: (0, usize::MAX),
            sees: (0, 0),
            items_body: false,
            in_items: false,
            impl_body: false,
            in_impl: false,
            receiver: false,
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

    /// `self.m(…)` or `self.m::<T>(…)`, the call `call`: a use of the receiver's member `m`. A
    /// field read (`self.x`) and a call of a field (`(self.f)()`) are none.
    fn receiver_call(&mut self, call: Node, cx: &Cx) {
        let Some(mut f) = call.child_by_field_name("function") else {
            return;
        };
        if f.kind() == "generic_function" {
            match f.child_by_field_name("function") {
                Some(g) => f = g,
                None => return,
            }
        }
        if f.kind() == "field_expression"
            && f.child_by_field_name("value")
                .is_some_and(|v| v.kind() == "self")
            && let Some(m) = f.child_by_field_name("field")
            && m.kind() == "field_identifier"
        {
            let member = self.text(m);
            self.refs
                .push((cx.owner, call.start_byte(), Ref::Receiver(member)));
        }
    }

    /// `<T as Trait>::m` and `<T>::m`, the path `node` whose prefix `path` is no plain path: a
    /// use of `T` with member `m`, of the receiver's member for `Self`.
    fn qualified(&mut self, node: Node, path: Node, cx: &Cx) {
        if path.kind() != "bracketed_type" {
            return;
        }
        let (Some(name), Some(inner)) = (node.child_by_field_name("name"), path.named_child(0))
        else {
            return;
        };
        let ty = match inner.kind() {
            "qualified_type" => match inner.child_by_field_name("type") {
                Some(t) => t,
                None => return,
            },
            _ => inner,
        };
        let Some(mut segs) = segments(ty, self.src) else {
            return;
        };
        if segs.is_empty() {
            return;
        }
        segs.push(self.text(name));
        self.path(segs, node.start_byte(), cx);
    }

    /// Records a plain name or path at `node` as a reference; false when it is no plain path.
    fn reference(&mut self, node: Node, cx: &Cx) -> bool {
        let Some(segs) = segments(node, self.src) else {
            return false;
        };
        self.path(segs, node.start_byte(), cx);
        true
    }

    /// A reference to the path `segs` written at byte `at`; nothing for no segment or more than
    /// `MAX_SEGMENTS`.
    fn path(&mut self, segs: Vec<String>, at: usize, cx: &Cx) {
        if segs.is_empty() || segs.len() > MAX_SEGMENTS {
            return;
        }
        if segs.len() == 1 {
            if !matches!(segs[0].as_str(), "self" | "crate" | "super" | "Self") {
                self.refs.push((
                    cx.owner,
                    at,
                    Ref::Name(segs.into_iter().next().unwrap_or_default()),
                ));
            }
            return;
        }
        let r = match segs[0].as_str() {
            "Self" if cx.receiver => Ref::Receiver(segs[1].clone()),
            "Self" => return,
            "crate" | "self" | "super" | "" => Ref::Rooted(normalize(segs, &cx.mods)),
            _ => Ref::Path(segs),
        };
        self.refs.push((cx.owner, at, r));
    }

    /// An outer attribute: the paths in its arguments (`#[arg(default_value_t =
    /// crate::budget::DEFAULT_BUDGET)]`) and its value are uses of `cx`'s owner, the item it is
    /// on (fifth audit U5, V6), except a lint's, a `cfg`'s or a doc's; a single word in the
    /// arguments only through an explicit binding (`Ref::Bound`). A string's text is not read.
    fn attribute<'t>(&mut self, node: Node<'t>, cx: &Cx, stack: &mut Vec<(Node<'t>, Cx)>) {
        let Some(attr) = node.named_child(0) else {
            return;
        };
        let Some(path) = attr.named_child(0) else {
            return;
        };
        if PLAIN_ATTRIBUTES.contains(&self.text(path).as_str()) {
            return;
        }
        if let Some(args) = attr.child_by_field_name("arguments") {
            self.tokens(args, cx, true);
        }
        if let Some(value) = attr.child_by_field_name("value") {
            stack.push((value, cx.clone()));
        }
    }

    /// The names and paths in a macro's arguments: a name or path not after a `.`. In an
    /// attribute's (`attribute`), a single word is a `Ref::Bound`.
    fn tokens(&mut self, tree: Node, cx: &Cx, attribute: bool) {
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
                    if segs.len() <= MAX_SEGMENTS {
                        segs.push(self.text(all[j + 1]));
                    }
                    j += 2;
                }
                // `self.m(…)` in a macro's arguments.
                if after_dot
                    && cx.receiver
                    && segs.len() == 1
                    && k.kind() == "identifier"
                    && i >= 2
                    && all[i - 2].kind() == "self"
                    && all.get(i + 1).is_some_and(|n| {
                        n.kind() == "token_tree" && self.src.get(n.start_byte()) == Some(&b'(')
                    })
                {
                    let member = segs.into_iter().next().unwrap_or_default();
                    self.refs
                        .push((cx.owner, k.start_byte(), Ref::Receiver(member)));
                } else if !after_dot && attribute && segs.len() == 1 && k.kind() == "identifier" {
                    let word = segs.into_iter().next().unwrap_or_default();
                    self.refs.push((cx.owner, k.start_byte(), Ref::Bound(word)));
                } else if !after_dot {
                    self.path(segs, k.start_byte(), cx);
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
                    let more = segments(t, self.src)?;
                    if more.is_empty() {
                        return None;
                    }
                    segs.extend(more);
                }
                if segs.len() > MAX_SEGMENTS {
                    return None;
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
                            Some(s) if !s.is_empty() => p.extend(s),
                            _ => continue,
                        },
                        None => p.push(String::new()),
                    }
                    // A group nested past the bound is left out (fifth audit U7).
                    if p.len() > MAX_SEGMENTS {
                        continue;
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
        // The file-level bindings' names, so that each path gets its binding once.
        let mut by_spec: HashSet<String> = self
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
            // Whether a declaration inside the owner hides the name written at `at`; a path's
            // head only one that can head a path.
            let hidden = |n: &str, head: bool| {
                declared
                    .get(&owner)
                    .and_then(|d| d.get(n))
                    .is_some_and(|list| {
                        list.iter()
                            .any(|d| (d.heads || !head) && d.from <= at && at < d.to)
                    })
            };
            let known = |n: &str| bound.contains(n) || items.contains(n);
            let open = |n: &str| self.glob && !PRELUDE.contains(&n);
            if let Ref::Bound(n) = &r
                && !bound.contains(n)
            {
                continue;
            }
            if let Ref::Receiver(m) = r {
                if owner.is_some() {
                    out.push(Use {
                        owner,
                        name: RECEIVER.into(),
                        member: Some(m),
                    });
                }
                continue;
            }
            let segs = match r {
                Ref::Name(n) | Ref::Bound(n) => {
                    let itself = owner.is_some_and(|k| {
                        let s = &self.symbols[k as usize];
                        s.name == n && s.kind != "method" && !bound.contains(&n)
                    });
                    if !hidden(&n, false) && !itself && (known(&n) || open(&n)) {
                        out.push(Use {
                            owner,
                            name: n,
                            member: None,
                        });
                    }
                    continue;
                }
                Ref::Path(segs) => {
                    if hidden(&segs[0], true) {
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
                Ref::Receiver(_) => continue,
            };
            let at = item_at(&segs);
            let spec = segs[..=at].join("::");
            if by_spec.insert(spec.clone()) {
                self.bind(segs[..=at].to_vec(), spec.clone(), None);
            }
            out.push(Use {
                owner,
                name: spec,
                member: segs.get(at + 1).cloned(),
            });
        }
        // The type of each item of an `impl` of a path: a binding of the path named by the
        // receiver, owned by the item. A path from a name the file binds goes through that
        // binding's specifier; one from an inline module of the file is left to the item's
        // parent, as before.
        for (items, segs, mods) in std::mem::take(&mut self.impl_paths) {
            let Some(full) = self.rooted(segs, &mods) else {
                continue;
            };
            let at = item_at(&full);
            let spec = full[..=at].join("::");
            self.edge(&spec);
            for k in items {
                self.uses.bindings.push(Binding {
                    local: RECEIVER.into(),
                    imported: full[at].clone(),
                    spec: spec.clone(),
                    owner: Some(k),
                });
            }
        }
        // Each trait a type implements or a trait extends: a use of the trait whose member is
        // `uses::BASE` and its position, owned as recorded (decision 0070). A plain name when the
        // file knows it (a binding or an item; a glob could give any name but the prelude's),
        // so a standard trait gives nothing; a path, under a binding named by its specifier, as
        // a path from a root is; one from an inline module of the file, by its last name.
        let mut count: HashMap<u32, u32> = HashMap::new();
        for (owner, segs, mods) in std::mem::take(&mut self.traits) {
            let last = segs.last().cloned().unwrap_or_default();
            let name = if segs.len() == 1 {
                let open = self.glob && !PRELUDE.contains(&last.as_str());
                if !(bound.contains(&last) || items.contains(&last) || open) {
                    continue;
                }
                last
            } else if modules.contains(segs[0].as_str()) {
                if !items.contains(&last) {
                    continue;
                }
                last
            } else {
                match self.rooted(segs, &mods) {
                    Some(full) if item_at(&full) + 1 == full.len() => {
                        let spec = full.join("::");
                        if by_spec.insert(spec.clone()) {
                            self.bind(full, spec.clone(), None);
                        }
                        spec
                    }
                    _ => continue,
                }
            };
            let at = count.entry(owner).or_insert(0);
            out.push(Use {
                owner: Some(owner),
                name,
                member: Some(format!("{BASE}{at}")),
            });
            *at += 1;
        }
        out.sort();
        out.dedup();
        let mut uses = std::mem::take(&mut self.uses);
        uses.uses = out;
        uses
    }

    /// The path `segs`, written in the inline modules `mods`, from its root: a path from a root
    /// as written (`self` and `super` rewritten), one from a name the file binds through that
    /// binding's specifier, else as written; `None` for one from an inline module of the file
    /// and for a standard crate's.
    fn rooted(&self, segs: Vec<String>, mods: &[String]) -> Option<Vec<String>> {
        let head = segs[0].as_str();
        let full = match head {
            "crate" | "self" | "super" | "" => normalize(segs, mods),
            _ if self
                .symbols
                .iter()
                .any(|s| s.kind == "module" && s.name == head) =>
            {
                return None;
            }
            _ => match self
                .uses
                .bindings
                .iter()
                .find(|b| b.owner.is_none() && b.local == head)
            {
                Some(b) => b
                    .spec
                    .split("::")
                    .map(String::from)
                    .chain(segs[1..].iter().cloned())
                    .collect(),
                None => segs,
            },
        };
        self.unalias(full)
    }
}
