//! The symbol graph of one worktree's view: which symbol, or file, uses which. Built from the
//! stored uses (`index::uses`) by resolving each name through the file's import bindings and
//! the re-exports of the files they name, and kept in the daemon's memory. The same for every
//! language with imports; what differs per language is `imports::Imports`'. See decisions 0031
//! and 0041.

use crate::git::{Checkout, Hash};
use crate::impact::Graph;
use crate::index::uses::{RECEIVER, Row, WHOLE_FILE};
use crate::locate::worktree;
use crate::store::{self, NamedSymbol, Store, StoredSymbol};
use anyhow::Result;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Symbol graphs kept in memory, the least recently used dropped first.
pub const KEEP: usize = 4;
/// Re-exports followed for one name, at most.
const MAX_HOPS: usize = 8;

/// An indexed code or test file of the view.
pub struct GraphFile {
    pub path: String,
    pub hash: Hash,
    pub kind: String,
    pub lines: usize,
    pub blob: i64,
    /// Its symbols in the order the indexer wrote them, shared with the store's memory.
    symbols: Arc<Vec<NamedSymbol>>,
}

impl GraphFile {
    pub fn symbols(&self) -> impl Iterator<Item = &StoredSymbol> {
        self.symbols.iter().map(|(_, _, s)| s)
    }

    pub fn symbol(&self, k: usize) -> &StoredSymbol {
        &self.symbols[k].2
    }

    pub fn is_test(&self) -> bool {
        self.kind == "test"
    }
}

/// A node: a file (its file-level uses) or one of its symbols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub file: usize,
    pub symbol: Option<usize>,
}

/// Nodes are numbered per file in path order: the file's own node, then one per symbol.
/// Edges are kept both ways as offsets into one list of targets.
#[derive(Default)]
pub struct SymbolGraph {
    files: Vec<GraphFile>,
    /// The first node of each file, and one past the last node.
    start: Vec<u32>,
    out_at: Vec<u32>,
    out: Vec<u32>,
    in_at: Vec<u32>,
    inn: Vec<u32>,
    /// The line ranges of test code in files that are not test files (`Uses::tests`), as
    /// (file, start, end), in file then line order.
    test_code: Vec<(u32, usize, usize)>,
    /// Per file, whether all of it is test code although it is no test file: the file of a
    /// `#[cfg(test)] mod tests;`, and the modules it declares (fifth audit U3).
    test_module: Vec<bool>,
}

impl SymbolGraph {
    pub fn files(&self) -> &[GraphFile] {
        &self.files
    }

    /// The file's position in `files`.
    pub fn file_of(&self, path: &str) -> Option<usize> {
        self.files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .ok()
    }

    pub fn file_node(&self, file: usize) -> u32 {
        self.start[file]
    }

    pub fn symbol_node(&self, file: usize, symbol: usize) -> u32 {
        self.start[file] + 1 + symbol as u32
    }

    pub fn node(&self, id: u32) -> Node {
        let file = self.start.partition_point(|&s| s <= id) - 1;
        let at = id - self.start[file];
        Node {
            file,
            symbol: (at > 0).then(|| at as usize - 1),
        }
    }

    /// The nodes `id` uses, in node order.
    pub fn uses(&self, id: u32) -> &[u32] {
        let i = id as usize;
        &self.out[self.out_at[i] as usize..self.out_at[i + 1] as usize]
    }

    /// The nodes that use `id`, in node order.
    pub fn used_by(&self, id: u32) -> &[u32] {
        let i = id as usize;
        &self.inn[self.in_at[i] as usize..self.in_at[i + 1] as usize]
    }

    pub fn node_count(&self) -> usize {
        self.start.last().copied().unwrap_or(0) as usize
    }

    pub fn edge_count(&self) -> usize {
        self.out.len()
    }

    /// Whether the node is test code: of a test file, or a symbol inside a file's test code
    /// (Rust's `#[cfg(test)] mod tests`).
    pub fn is_test_node(&self, id: u32) -> bool {
        let n = self.node(id);
        if self.is_test_file(n.file) {
            return true;
        }
        let Some(k) = n.symbol else {
            return false;
        };
        let line = self.files[n.file].symbol(k).start;
        self.test_ranges(n.file)
            .iter()
            .any(|&(_, a, b)| (a..=b).contains(&line))
    }

    /// Whether all of the file is test code: a test file, or a module declared under
    /// `#[cfg(test)]` (`mod tests;`) and the modules it declares.
    pub fn is_test_file(&self, file: usize) -> bool {
        self.files[file].is_test() || self.test_module.get(file).copied().unwrap_or(false)
    }

    /// Whether a file that is not all test code holds some (Rust's `#[cfg(test)] mod tests`).
    pub fn has_test_code(&self, file: usize) -> bool {
        !self.is_test_file(file) && !self.test_ranges(file).is_empty()
    }

    fn test_ranges(&self, file: usize) -> &[(u32, usize, usize)] {
        let f = file as u32;
        let a = self.test_code.partition_point(|t| t.0 < f);
        let b = self.test_code.partition_point(|t| t.0 <= f);
        &self.test_code[a..b]
    }

    /// Bytes the graph holds itself, estimated; the symbols it shares with the store are not
    /// counted (see `symbol_bytes`).
    pub fn bytes(&self) -> usize {
        let files: usize = self
            .files
            .iter()
            .map(|f| std::mem::size_of::<GraphFile>() + f.path.capacity() + f.kind.capacity())
            .sum();
        files
            + 4 * (self.start.capacity()
                + self.out_at.capacity()
                + self.out.capacity()
                + self.in_at.capacity()
                + self.inn.capacity())
            + self.test_code.capacity() * std::mem::size_of::<(u32, usize, usize)>()
            + self.test_module.capacity()
    }

    /// Bytes of the symbols the graph shares with the store's memory, estimated.
    pub fn symbol_bytes(&self) -> usize {
        self.files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .map(|(_, lower, s)| {
                std::mem::size_of::<NamedSymbol>()
                    + lower.capacity()
                    + s.name.capacity()
                    + s.kind.capacity()
                    + s.signature.capacity()
                    + s.parent.as_ref().map_or(0, |p| p.capacity())
                    + s.doc.as_ref().map_or(0, |d| d.capacity())
            })
            .sum()
    }

    /// Builds the graph of the worktree's view from its stored symbols and uses; `graph` is the
    /// import graph of the same view, whose resolved specifiers it reads.
    pub fn build(store: &Store, checkout: &Checkout, graph: &Graph) -> Result<SymbolGraph> {
        let id = worktree(store, checkout)?;
        let all = store::files_shared(store, id)?;
        let chosen: Vec<&store::File> = all
            .iter()
            .filter(|f| f.indexed && (f.kind == "code" || f.kind == "test"))
            .collect();
        let mut blobs: Vec<i64> = chosen.iter().map(|f| f.blob_id).collect();
        blobs.sort_unstable();
        blobs.dedup();
        let symbols = store::symbols_by_blob(store, &blobs)?;
        let mut rows: HashMap<i64, Row> = HashMap::new();
        {
            let mut stmt = store.conn.prepare(
                "SELECT u.blob_id, u.data FROM uses u WHERE u.blob_id IN
                     (SELECT b.id FROM view v JOIN blob b ON b.hash = v.hash WHERE v.worktree_id = ?1)",
            )?;
            let raw =
                stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            for row in raw {
                let (blob, data) = row?;
                rows.insert(blob, Row::decode(&data)?);
            }
        }
        let empty = Arc::new(Vec::new());
        let files: Vec<GraphFile> = chosen
            .iter()
            .map(|f| GraphFile {
                path: f.path.clone(),
                hash: f.hash,
                kind: f.kind.clone(),
                lines: f.lines,
                blob: f.blob_id,
                symbols: symbols.get(&f.blob_id).cloned().unwrap_or(empty.clone()),
            })
            .collect();
        let mut start = Vec::with_capacity(files.len() + 1);
        let mut next = 0u32;
        for f in &files {
            start.push(next);
            next += 1 + f.symbols.len() as u32;
        }
        start.push(next);
        let mut g = SymbolGraph {
            files,
            start,
            ..SymbolGraph::default()
        };
        let no_uses = Row::default();
        for (i, f) in g.files.iter().enumerate() {
            if let Some(row) = rows.get(&f.blob).filter(|r| !r.tests.is_empty()) {
                for &k in &row.tests {
                    if let Some((_, _, s)) = f.symbols.get(k as usize) {
                        g.test_code.push((i as u32, s.start, s.end));
                    }
                }
            }
        }
        g.test_code.sort_unstable();
        let every: Vec<bool> = g
            .files
            .iter()
            .map(|f| crate::imports::of(&f.path).is_some_and(|l| l.reaches_private()))
            .collect();
        let mut file_at = vec![NO_FILE; graph.path_count()];
        for (i, f) in g.files.iter().enumerate() {
            if let Some(at) = graph.path_index(&f.path) {
                file_at[at] = i as u32;
            }
        }
        let data = Data {
            graph: &g,
            uses: g
                .files
                .iter()
                .map(|f| rows.get(&f.blob).unwrap_or(&no_uses))
                .collect(),
            tops: g
                .files
                .iter()
                .zip(&every)
                .map(|(f, &e)| names(f, false, e))
                .collect(),
            exported: g
                .files
                .iter()
                .zip(&every)
                .map(|(f, &e)| names(f, true, e))
                .collect(),
            imports: graph,
            at: g.files.iter().map(|f| graph.path_index(&f.path)).collect(),
            file_at,
        };
        let test_module = test_modules(&data);
        let mut state = State {
            memo: vec![HashMap::new(); g.files.len()],
            targets: vec![None; g.files.len()],
            offers: vec![None; g.files.len()],
            visited: vec![0; g.files.len()],
            lookup: 0,
        };
        let mut edges: Vec<(u32, u32)> = Vec::new();
        // Per type or trait node and item name, the items of its `impl` and `trait` blocks; and
        // the uses of a member on a name that reached a node, as (user, node, member).
        let mut members: HashMap<(u32, &str), Vec<u32>> = HashMap::new();
        let mut pending: Vec<(u32, u32, &str)> = Vec::new();
        for f in 0..g.files.len() {
            let u = data.uses[f];
            let count = g.files[f].symbols.len();
            let lang = crate::imports::of(&g.files[f].path);
            let class_members = lang.is_some_and(|l| l.class_members());
            let type_members = lang.is_some_and(|l| l.type_members());
            let receiver = lang.is_some_and(|l| l.receiver_uses());
            // Per binding, by the symbol it applies to (none: the whole file) and local name (its
            // index in the row's strings): the node a bare use reaches, and the file it names.
            type Bound = (Option<u32>, Option<usize>, bool);
            let mut bound: HashMap<(Option<u32>, u32), Bound> = HashMap::new();
            // Glob imports (`use a::*`): the symbol they apply to and the file they name.
            let mut globs: Vec<(Option<u32>, usize)> = Vec::new();
            // Per item of a Rust `impl` of a path, the node its type's path reaches, if any
            // (its binding named by the receiver; decision 0069). In another language a binding
            // of that name is an ordinary one (audit 33).
            let mut typed: HashMap<u32, Option<u32>> = HashMap::new();
            for b in &u.bindings {
                let imported = u.str(b.imported);
                let resolved = data.resolve_whole(f, u.str(b.spec));
                let file = resolved.map(|(h, _)| h);
                // A namespace: `* as ns`, or a path naming a module's file.
                let namespace = imported == "*" || resolved.is_some_and(|(_, w)| w);
                if u.str(b.local) == "*" {
                    if let Some(h) = file.filter(|&h| h != f) {
                        globs.push((b.owner, h));
                    }
                    continue;
                }
                let reached = file.map(|h| {
                    if namespace {
                        g.file_node(h)
                    } else {
                        data.find_top(&mut state, h, imported)
                            .unwrap_or(g.file_node(h))
                    }
                });
                if type_members
                    && u.str(b.local) == RECEIVER
                    && let Some(k) = b.owner
                {
                    typed.insert(k, reached.filter(|_| !namespace));
                    continue;
                }
                bound
                    .entry((b.owner, b.local))
                    .or_insert((reached, file, namespace));
            }
            // Per symbol, the type or trait node of its `impl` or `trait` block (Rust).
            let mut holders: Vec<Option<u32>> = Vec::new();
            // The items of the file's `impl` and `trait` blocks (Rust; decision 0063): each under
            // the type or trait its parent's name reaches here, as a use of that name in the
            // file would.
            if type_members {
                holders = vec![None; count];
                // The last parent resolved and its node: a block's items follow one another.
                let mut last: Option<(&str, Option<u32>)> = None;
                for (k, s) in g.files[f].symbols().enumerate() {
                    // A block's items are methods, constants and types; an inline module's
                    // functions and other items have the module as parent.
                    let Some(p) = s.parent.as_deref() else {
                        continue;
                    };
                    if !matches!(s.kind.as_str(), "method" | "const" | "type") {
                        continue;
                    }
                    let holder = match last {
                        // An `impl` of a path: what the path reaches, else nothing.
                        _ if typed.contains_key(&(k as u32)) => typed[&(k as u32)],
                        Some((q, t)) if q == p => t,
                        _ => {
                            let binding = u
                                .bindings
                                .iter()
                                .find(|b| b.owner.is_none() && u.str(b.local) == p)
                                .and_then(|b| bound.get(&(None, b.local)));
                            let t = match binding {
                                Some(&(_, Some(_), true)) => None,
                                Some(&(Some(reached), _, _)) => Some(reached),
                                _ => match top(&data.tops[f], p) {
                                    Some(j) => Some(g.symbol_node(f, j)),
                                    None => globs
                                        .iter()
                                        .filter(|(o, _)| o.is_none())
                                        .find_map(|&(_, h)| data.find_top(&mut state, h, p)),
                                },
                            };
                            last = Some((p, t));
                            t
                        }
                    };
                    if let Some(t) = holder.filter(|&t| data.is_type(t)) {
                        members
                            .entry((t, s.name.as_str()))
                            .or_default()
                            .push(g.symbol_node(f, k));
                        holders[k] = Some(t);
                    }
                }
            }
            // Per method of a class-like of the file (Python, PHP), the class-like whose method it
            // is, and per class-like its methods by name (decision 0069): one forward pass over
            // each class-like's members, a later (nested) class of the method's parent's name
            // taking it over, as the nearest holds it (audit 33).
            let mut owner_of: Vec<Option<usize>> = Vec::new();
            let mut by_class: HashMap<usize, HashMap<&str, Vec<u32>>> = HashMap::new();
            if receiver && !type_members {
                let file = &g.files[f];
                owner_of = vec![None; count];
                for (c, class) in file.symbols().enumerate() {
                    if matches!(class.kind.as_str(), "method" | "function") {
                        continue;
                    }
                    for (j, x) in file.symbols().enumerate().skip(c + 1) {
                        if x.parent.is_none() || x.start > class.end {
                            break;
                        }
                        if x.kind == "method" && x.parent.as_deref() == Some(class.name.as_str()) {
                            owner_of[j] = Some(c);
                        }
                    }
                }
                for (j, c) in owner_of.iter().enumerate() {
                    if let Some(c) = *c {
                        by_class
                            .entry(c)
                            .or_default()
                            .entry(file.symbol(j).name.as_str())
                            .or_default()
                            .push(g.symbol_node(f, j));
                    }
                }
            }
            for us in &u.uses {
                let from = match us.owner {
                    None => g.file_node(f),
                    Some(k) if (k as usize) < count => g.symbol_node(f, k as usize),
                    Some(_) => continue,
                };
                // A member of the receiver (`self.m()`, `Self::m()`, `$this->m()`; decision
                // 0069): the items of that name of the owner's type (Rust) or class, else
                // nothing; never through a binding.
                if let Some(m) = us.member
                    && receiver
                    && u.str(us.name) == RECEIVER
                {
                    let Some(k) = us.owner.map(|k| k as usize) else {
                        continue;
                    };
                    if type_members {
                        if let Some(&Some(t)) = holders.get(k) {
                            pending.push((from, t, u.str(m)));
                        }
                    } else if let Some(&Some(c)) = owner_of.get(k)
                        && let Some(targets) = by_class.get(&c).and_then(|n| n.get(u.str(m)))
                    {
                        edges.extend(targets.iter().filter(|&&t| t != from).map(|&t| (from, t)));
                    }
                    continue;
                }
                // A binding first, one declared inside the symbol before one of the file: a static
                // import cannot share a top-level symbol's name, and `const m = await import(…)`
                // binds the name its own declarator declares.
                let binding = us
                    .owner
                    .and_then(|k| bound.get(&(Some(k), us.name)))
                    .or_else(|| bound.get(&(None, us.name)));
                let to = match binding {
                    Some(&(_, Some(h), true)) => match us.member {
                        Some(m) => Some(
                            data.find_top(&mut state, h, u.str(m))
                                .unwrap_or(g.file_node(h)),
                        ),
                        None => Some(g.file_node(h)),
                    },
                    // A function has no members: `f::x` through a binding that reached one
                    // names something else (a crate or module of that name).
                    Some(&(Some(reached), _, _))
                        if us.member.is_some() && data.is_function(reached) =>
                    {
                        None
                    }
                    Some(&(Some(reached), _, _)) => Some(reached),
                    // No binding, or one to no file of the graph (an external package, JSON):
                    // the file's own top-level symbol of that name, else what a glob import of
                    // the symbol or the file offers.
                    _ => match top(&data.tops[f], u.str(us.name)) {
                        Some(k) => Some(g.symbol_node(f, k)),
                        None if globs.is_empty() => None,
                        None => globs
                            .iter()
                            .filter(|(o, _)| o.is_none() || *o == us.owner)
                            .find_map(|&(_, h)| data.find_top(&mut state, h, u.str(us.name))),
                    },
                };
                // A member of a class (TypeScript's `this.m`, `super.m`, `C.m`; decision 0051):
                // the class's methods of that name, else nothing.
                if class_members
                    && let Some(m) = us.member
                    && !binding.is_some_and(|b| b.2)
                {
                    if let Some(to) = to {
                        data.class_methods(to, u.str(m), |t| {
                            if t != from {
                                edges.push((from, t));
                            }
                        });
                    }
                    continue;
                }
                // A member of a type or trait (Rust's `Type::m`; decision 0063): the type, and
                // its items of that name once every file's are known.
                if type_members
                    && let Some(m) = us.member
                    && !binding.is_some_and(|b| b.2)
                    && let Some(to) = to
                {
                    pending.push((from, to, u.str(m)));
                }
                if let Some(to) = to
                    && to != from
                {
                    edges.push((from, to));
                }
            }
        }
        for (from, to, m) in pending {
            if let Some(items) = members.get(&(to, m)) {
                edges.extend(items.iter().filter(|&&t| t != from).map(|&t| (from, t)));
            }
        }
        drop(data);
        let (test_module, declarations) = test_module;
        g.test_module = test_module;
        g.test_code
            .retain(|&(f, start, _)| !declarations.contains(&(f, start)));
        edges.sort_unstable();
        edges.dedup();
        let n = g.node_count();
        (g.out_at, g.out) = offsets(n, edges.iter().copied());
        edges.sort_unstable_by_key(|&(a, b)| (b, a));
        (g.in_at, g.inn) = offsets(n, edges.iter().map(|&(a, b)| (b, a)));
        Ok(g)
    }
}

/// Per file, whether a `#[cfg(test)]` module declaration (`mod tests;`, a test symbol of kind
/// `module` whose name a file-level `self::…::<name>` binding names) or its own `#![cfg(test)]`
/// makes all of it test code, and so the modules it declares in turn. Also those declarations, as (file, first line): they
/// hold no test code themselves.
fn test_modules(data: &Data) -> (Vec<bool>, Vec<(u32, usize)>) {
    let g = data.graph;
    let mut marked = vec![false; g.files.len()];
    // The files declared by `f`'s bindings named `name` (any name with `None`).
    let declared = |f: usize, name: Option<&str>| -> Vec<usize> {
        let u = data.uses[f];
        u.bindings
            .iter()
            .filter(|b| b.owner.is_none())
            .filter(|b| {
                let (local, spec) = (u.str(b.local), u.str(b.spec));
                name.is_none_or(|n| n == local)
                    && spec.starts_with("self::")
                    && spec.rsplit("::").next() == Some(local)
            })
            .filter_map(|b| data.resolve_whole(f, u.str(b.spec)))
            .filter(|&(h, whole)| whole && h != f)
            .map(|(h, _)| h)
            .collect()
    };
    let mut todo: Vec<usize> = Vec::new();
    let mut declarations = Vec::new();
    for (f, file) in g.files.iter().enumerate() {
        // `#![cfg(test)]`: all of the file (fifth audit V11).
        if data.uses[f].tests.contains(&WHOLE_FILE) {
            todo.push(f);
        }
        for &k in &data.uses[f].tests {
            if let Some((_, _, s)) = file.symbols.get(k as usize)
                && s.kind == "module"
            {
                let files = declared(f, Some(&s.name));
                if !files.is_empty() {
                    declarations.push((f as u32, s.start));
                }
                todo.extend(files);
            }
        }
    }
    while let Some(h) = todo.pop() {
        if !marked[h] && !g.files[h].is_test() {
            marked[h] = true;
            todo.extend(declared(h, None));
        }
    }
    (marked, declarations)
}

/// The offsets and targets of `edges`, sorted by source, for `n` nodes.
fn offsets(n: usize, edges: impl Iterator<Item = (u32, u32)>) -> (Vec<u32>, Vec<u32>) {
    let mut at = vec![0u32; n + 1];
    let mut targets = Vec::new();
    for (from, to) in edges {
        at[from as usize + 1] += 1;
        targets.push(to);
    }
    for i in 0..n {
        at[i + 1] += at[i];
    }
    targets.shrink_to_fit();
    (at, targets)
}

/// The file's top-level symbols (exported ones only with `exported`) by name, sorted, the first
/// of each name kept. For a file of a language whose bindings reach every item (`every`,
/// `Imports::reaches_private`), its top-level items whatever their visibility, then the items
/// of its inline modules.
fn names(f: &GraphFile, exported: bool, every: bool) -> Vec<(&str, usize)> {
    let mut out: Vec<(&str, usize)> = f
        .symbols()
        .enumerate()
        .filter(|(_, s)| s.parent.is_none() && (s.exported || !exported || every))
        .map(|(k, s)| (s.name.as_str(), k))
        .collect();
    if every {
        let modules: Vec<&str> = f
            .symbols()
            .filter(|s| s.kind == "module")
            .map(|s| s.name.as_str())
            .collect();
        out.extend(
            f.symbols()
                .enumerate()
                .filter(|(_, s)| {
                    s.kind != "method" && s.parent.as_deref().is_some_and(|p| modules.contains(&p))
                })
                .map(|(k, s)| (s.name.as_str(), k)),
        );
        // Stable: top-level items stay before inline modules' of the same name.
        out.sort_by_key(|&(name, _)| name);
    } else {
        out.sort_by_key(|&(name, k)| (name, k));
    }
    out.dedup_by_key(|(name, _)| *name);
    out
}

fn top(names: &[(&str, usize)], name: &str) -> Option<usize> {
    names
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| names[i].1)
}

/// What resolution reads.
struct Data<'a> {
    graph: &'a SymbolGraph,
    uses: Vec<&'a Row>,
    tops: Vec<Vec<(&'a str, usize)>>,
    exported: Vec<Vec<(&'a str, usize)>>,
    /// The import graph, its paths and resolved specifiers.
    imports: &'a Graph,
    /// Per file, its index among the import graph's paths.
    at: Vec<Option<usize>>,
    /// Per path of the import graph, its file, or `NO_FILE`.
    file_at: Vec<u32>,
}

/// In `Data::file_at`: a path that is no file of the graph.
const NO_FILE: u32 = u32::MAX;

/// The file an export row's specifier names (`Data::resolve`), and whether it names it as a
/// whole.
type Target = Option<(usize, bool)>;

/// What a file's `export *` rows offer, built on first need: per name, the rows (by position)
/// whose file exports it itself; and the rows whose file has `export *` rows of its own, which
/// may offer any name. Any other row cannot offer a name it does not list.
#[derive(Default)]
struct Offers<'a> {
    named: HashMap<&'a str, Vec<u32>>,
    open: Vec<u32>,
}

/// What resolution writes: scratch space, and per file the node each exported name reached.
struct State<'a> {
    memo: Vec<HashMap<&'a str, Option<u32>>>,
    /// Per file, the file each of its export rows' specifiers names, resolved on first need.
    targets: Vec<Option<Rc<Vec<Target>>>>,
    /// Per file, what its `export *` rows offer.
    offers: Vec<Option<Rc<Offers<'a>>>>,
    /// Per file, the lookup that last visited it.
    visited: Vec<u32>,
    lookup: u32,
}

impl<'a> Data<'a> {
    /// Whether the node is a function symbol.
    fn is_function(&self, id: u32) -> bool {
        let n = self.graph.node(id);
        n.symbol
            .is_some_and(|k| self.graph.files[n.file].symbol(k).kind == "function")
    }

    /// Whether the node is a type or trait symbol (Rust's struct, union, enum, trait or type
    /// alias), whose `impl` and `trait` blocks hold items.
    fn is_type(&self, id: u32) -> bool {
        let n = self.graph.node(id);
        n.symbol.is_some_and(|k| {
            matches!(
                self.graph.files[n.file].symbol(k).kind.as_str(),
                "struct" | "enum" | "trait" | "type"
            )
        })
    }

    /// Each method named `member` of the class the node `id` stands for: the class itself, or the
    /// first top-level class of its name in its file (`interface C` merged with `class C`), else
    /// the class-like itself (PHP's interface, trait or enum). A getter and its setter are both.
    fn class_methods(&self, id: u32, member: &str, edge: impl FnMut(u32)) {
        let n = self.graph.node(id);
        let Some(k) = n.symbol else { return };
        let f = &self.graph.files[n.file];
        let s = f.symbol(k);
        if s.parent.is_some() {
            return;
        }
        let class = match s.kind.as_str() {
            "class" => Some(k),
            kind => f
                .symbols()
                .position(|x| x.parent.is_none() && x.kind == "class" && x.name == s.name)
                .or_else(|| matches!(kind, "interface" | "trait" | "enum").then_some(k)),
        };
        if let Some(c) = class {
            self.methods_of(n.file, c, member, edge);
        }
    }

    /// Each method named `member` of the top-level class-like symbol `c` of `file`: those after
    /// it, up to the next top-level symbol and inside its lines, whose parent it is (a one-line
    /// bundle's classes end at the next one, audit 33).
    fn methods_of(&self, file: usize, c: usize, member: &str, mut edge: impl FnMut(u32)) {
        let f = &self.graph.files[file];
        let class = f.symbol(c);
        for j in c + 1..f.symbols.len() {
            let x = f.symbol(j);
            if x.parent.is_none() || x.start > class.end {
                break;
            }
            if x.kind == "method"
                && x.name == member
                && x.parent.as_deref() == Some(class.name.as_str())
            {
                edge(self.graph.symbol_node(file, j));
            }
        }
    }

    /// The graph file a specifier written in `from` names, as the import graph resolved it, and
    /// whether it names it as a whole.
    fn resolve_whole(&self, from: usize, spec: &str) -> Option<(usize, bool)> {
        let (at, whole) = self.imports.resolved_whole(self.at[from]?, spec)?;
        let h = self.file_at[at];
        (h != NO_FILE).then_some((h as usize, whole))
    }

    /// The node the export `name` of file `g` stands for, remembered per file and name.
    fn find_top(&self, state: &mut State<'a>, g: usize, name: &'a str) -> Option<u32> {
        if let Some(&hit) = state.memo[g].get(name) {
            return hit;
        }
        state.lookup += 1;
        let hit = self.find(state, g, name, 0);
        state.memo[g].insert(name, hit);
        hit
    }

    /// The files the export rows of `g` name, in row order.
    fn targets(&self, state: &mut State<'a>, g: usize) -> Rc<Vec<Target>> {
        if let Some(t) = &state.targets[g] {
            return t.clone();
        }
        let row = self.uses[g];
        let t: Rc<Vec<Target>> = Rc::new(
            row.exports
                .iter()
                .map(|e| e.spec.and_then(|s| self.resolve_whole(g, row.str(s))))
                .collect(),
        );
        state.targets[g] = Some(t.clone());
        t
    }

    /// What the `export *` rows of `g` offer (see `Offers`).
    fn offers(&self, state: &mut State<'a>, g: usize, targets: &[Target]) -> Rc<Offers<'a>> {
        if let Some(o) = &state.offers[g] {
            return o.clone();
        }
        let row = self.uses[g];
        let mut offers = Offers::default();
        for (at, (e, target)) in row.exports.iter().zip(targets).enumerate() {
            let (at, Some((h, _))) = (at as u32, *target) else {
                continue;
            };
            if row.str(e.name) != "*" {
                continue;
            }
            let theirs = self.uses[h];
            if theirs.exports.iter().any(|x| theirs.str(x.name) == "*") {
                offers.open.push(at);
                continue;
            }
            let names = self.exported[h].iter().map(|&(n, _)| n);
            for n in names.chain(theirs.exports.iter().map(|x| theirs.str(x.name))) {
                let list = offers.named.entry(n).or_default();
                if list.last() != Some(&at) {
                    list.push(at);
                }
            }
        }
        let offers = Rc::new(offers);
        state.offers[g] = Some(offers.clone());
        offers
    }

    /// The export `name` of file `g`: an exported top-level symbol of that name (for `default`,
    /// an anonymous default export), else an export row of that name, else each `export *` in
    /// turn (never for `default`). At most `MAX_HOPS` re-exports deep, and no file twice while
    /// looking for one name (a renaming re-export starts afresh for the name it stands for).
    fn find(&self, state: &mut State<'a>, g: usize, name: &'a str, depth: usize) -> Option<u32> {
        if depth > MAX_HOPS || state.visited[g] == state.lookup {
            return None;
        }
        state.visited[g] = state.lookup;
        if let Some(k) = top(&self.exported[g], name) {
            return Some(self.graph.symbol_node(g, k));
        }
        let row = self.uses[g];
        if row.exports.is_empty() {
            return None;
        }
        let targets = self.targets(state, g);
        for (e, target) in row.exports.iter().zip(targets.iter()) {
            if row.str(e.name) != name {
                continue;
            }
            let wanted = row.str(e.target);
            match (e.spec, target) {
                (None, _) => {
                    if let Some(k) = top(&self.tops[g], wanted) {
                        return Some(self.graph.symbol_node(g, k));
                    }
                }
                (Some(_), Some((h, whole))) => {
                    if wanted == "*" || *whole {
                        return Some(self.graph.file_node(*h));
                    }
                    // Another name: a file seen while looking for this one may hold it.
                    if wanted != name {
                        state.lookup += 1;
                    }
                    let found = self.find(state, *h, wanted, depth + 1);
                    return Some(found.unwrap_or(self.graph.file_node(*h)));
                }
                (Some(_), None) => {}
            }
        }
        if name == "default" {
            return None;
        }
        // The `export *` rows that may offer the name, in row order.
        let offers = self.offers(state, g, &targets);
        let named = offers.named.get(name).map_or(&[][..], Vec::as_slice);
        let (mut i, mut j) = (0, 0);
        while i < named.len() || j < offers.open.len() {
            let at = if j == offers.open.len() || (i < named.len() && named[i] < offers.open[j]) {
                i += 1;
                named[i - 1]
            } else {
                j += 1;
                offers.open[j - 1]
            };
            if let Some((h, _)) = targets[at as usize]
                && let Some(found) = self.find(state, h, name, depth + 1)
            {
                return Some(found);
            }
        }
        None
    }
}

/// The symbol graphs of a few worktrees, each with the view hash it was built from.
pub struct Cache<T> {
    /// Least recently used first.
    entries: Vec<(String, u64, Arc<T>)>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            entries: Vec::new(),
        }
    }
}

impl<T> Cache<T> {
    /// The graph of `root` built from `view`, now the most recently used, if there is one.
    pub fn peek(&mut self, root: &str, view: u64) -> Option<Arc<T>> {
        let i = self
            .entries
            .iter()
            .position(|(r, v, _)| r == root && *v == view)?;
        let entry = self.entries.remove(i);
        let g = entry.2.clone();
        self.entries.push(entry);
        Some(g)
    }

    /// Keeps `g` as the graph of `root` built from `view`, in place of any other of `root`;
    /// keeps at most `KEEP`, dropping the least recently used.
    pub fn put(&mut self, root: &str, view: u64, g: Arc<T>) {
        self.forget(root);
        self.entries.push((root.to_string(), view, g));
        if self.entries.len() > KEEP {
            self.entries.remove(0);
        }
    }

    pub fn forget(&mut self, root: &str) {
        self.entries.retain(|(r, _, _)| r != root);
    }

    /// The roots held, least recently used first.
    pub fn roots(&self) -> Vec<&str> {
        self.entries.iter().map(|(r, _, _)| r.as_str()).collect()
    }
}
