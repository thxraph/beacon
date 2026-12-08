//! The daemon methods behind `beacon graph` and the page's graph: the module graph
//! (`graph.modules`), one module's files (`graph.module`), one file (`graph.file`), one symbol's
//! uses and users (`graph.symbol`), a search (`graph.find`), the whole view's files and imports
//! (`graph.map`), the files the working tree changed (`graph.changed`), and the card map's
//! levels (`graph.board`, in `board.rs`). Each answers JSON from the worktree's import graph and
//! symbol graph (`graph.changed` from its view and `HEAD`); `render` turns it into the command's
//! text. See docs/architecture.md#the-graph-methods.

use crate::git::{self, Checkout};
use crate::impact::Graph;
use crate::ops::Ops;
use crate::pointer;
use crate::profile::Repo;
use crate::repo::str_param;
use crate::stats::arr;
use crate::store::{self, Store};
use crate::symgraph::SymbolGraph;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// The daemon methods of this module.
pub const METHODS: &[&str] = &[
    "graph.modules",
    "graph.module",
    "graph.file",
    "graph.symbol",
    "graph.find",
    "graph.map",
    "graph.changed",
    "graph.board",
];

/// Most files `graph.module` lists.
const MAX_FILES: usize = 200;
/// Most entries of any other list.
const MAX_LIST: usize = 100;
/// Most matches `graph.symbol` lists for a name several files define.
const MAX_MATCHES: usize = 20;
/// `graph.find`'s limit when the request gives none.
const FIND_LIMIT: usize = 20;
/// Most files `graph.map` lists (and its `limit` when the request gives none).
const MAX_MAP_FILES: usize = 20_000;
/// Files the text of `beacon graph map` lists.
const MAP_TEXT_FILES: usize = 20;

/// Whether `method` is one of this module's.
pub fn is_method(method: &str) -> bool {
    METHODS.contains(&method)
}

pub fn handle(ops: &Ops, method: &str, params: &Value) -> Result<Value> {
    let checkout = target(ops, params)?;
    if let Some(line) = ops.refusal(&ops.list()?, &checkout) {
        bail!(line);
    }
    if method == "graph.changed" {
        // The view and `HEAD` alone: no graph to build. Asked about right after an edit, so
        // refreshed whatever the refresh window.
        return ops.with_fresh_repo(&checkout, |store, _| changed(store, &checkout));
    }
    ops.with_graphs(&checkout, |store, repo, graphs, sg| {
        let cx = Cx {
            store,
            checkout: &checkout,
            repo,
            graph: &graphs.import,
            sg,
        };
        // Nothing it is made from changes while the graphs are kept.
        let modules = || -> Result<&Value> {
            match graphs.modules.get() {
                Some(v) => Ok(v),
                None => {
                    let v = cx.modules()?;
                    Ok(graphs.modules.get_or_init(|| v))
                }
            }
        };
        match method {
            "graph.modules" => Ok(modules()?.clone()),
            "graph.map" => cx.map(
                modules()?,
                params["limit"]
                    .as_u64()
                    .map_or(MAX_MAP_FILES, |n| n.min(MAX_MAP_FILES as u64) as usize),
            ),
            "graph.module" => cx.module(str_param(params, "module")?),
            "graph.file" => cx.file(str_param(params, "path")?),
            "graph.symbol" => cx.symbol(str_param(params, "target")?),
            "graph.board" => {
                crate::board::answer(store, &checkout, repo, graphs, sg, ops.home(), params)
            }
            "graph.find" => cx.find(
                params["query"].as_str().unwrap_or_default(),
                params["limit"]
                    .as_u64()
                    .map_or(FIND_LIMIT, |n| n.min(MAX_LIST as u64) as usize),
                params["plain_names"] == json!(true),
            ),
            _ => bail!("unknown method {method}"),
        }
    })
}

/// The worktree asked about: an explicit `worktree` root, else the main checkout of `repo`
/// (resolved as `repo.folders` resolves it), else the worktree holding `cwd`.
fn target(ops: &Ops, params: &Value) -> Result<Checkout> {
    let given = |key: &str| params[key].as_str().filter(|s| !s.is_empty());
    if let Some(root) = given("worktree") {
        return git::discover_fast(Path::new(root));
    }
    if let Some(repo) = given("repo") {
        let c = crate::repo::main_checkout(ops, given("cwd"), repo)?;
        return git::discover_fast(Path::new(&c.root));
    }
    let Some(cwd) = given("cwd") else {
        bail!("the request has no cwd, repo or worktree");
    };
    git::discover_fast(Path::new(cwd))
}

struct Cx<'a> {
    store: &'a Store,
    checkout: &'a Checkout,
    repo: &'a Repo,
    graph: &'a Graph,
    sg: &'a SymbolGraph,
}

/// A file graph entry: its path and module.
fn path_entry(repo: &Repo, path: &str) -> Value {
    json!({"path": path, "module": module_name(repo, path)})
}

fn module_name(repo: &Repo, path: &str) -> Option<String> {
    repo.module_of(path).map(|m| m.name.clone())
}

/// A file listed by `graph.module` or `graph.map`: its path, kind, importer and import counts,
/// and its index in the import graph.
struct Row<'v> {
    path: &'v str,
    kind: &'v str,
    ins: usize,
    outs: usize,
    at: usize,
}

impl Cx<'_> {
    /// The worktree's current view, shared with the store's memory.
    fn view(&self) -> Result<store::SharedFiles> {
        let id = crate::locate::worktree(self.store, self.checkout)?;
        store::files_shared(self.store, id)
    }

    /// How many symbols the symbol graph holds for `path`.
    fn symbol_count(&self, path: &str) -> usize {
        self.sg
            .file_of(path)
            .map_or(0, |i| self.sg.files()[i].symbols().count())
    }

    /// `files` with their import counts, most connected first then by path (with `linked_only`,
    /// those with an import edge), the first `cap` of them, how many more there were, and the
    /// imports among those listed as (row, row) pairs, by importing row then imported row.
    fn rows<'v>(
        &self,
        files: impl Iterator<Item = &'v store::File>,
        cap: usize,
        linked_only: bool,
    ) -> (Vec<Row<'v>>, usize, Vec<(usize, usize)>) {
        let g = self.graph;
        let mut rows: Vec<Row> = files
            .filter_map(|f| {
                let at = g.path_index(&f.path)?;
                let (ins, outs) = (g.importers_at(at).len(), g.imports_at(at).len());
                (!linked_only || ins + outs > 0).then_some(Row {
                    path: &f.path,
                    kind: &f.kind,
                    ins,
                    outs,
                    at,
                })
            })
            .collect();
        rows.sort_unstable_by(|a, b| {
            (b.ins + b.outs)
                .cmp(&(a.ins + a.outs))
                .then(a.path.cmp(b.path))
        });
        let more = rows.len().saturating_sub(cap);
        rows.truncate(cap);
        // Per path index of the import graph: its row, if listed.
        let mut listed = vec![None; g.path_count()];
        for (i, r) in rows.iter().enumerate() {
            listed[r.at] = Some(i);
        }
        let mut links = Vec::new();
        let mut targets = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            targets.clear();
            targets.extend(
                g.imports_at(r.at)
                    .iter()
                    .filter_map(|&k| listed[k as usize]),
            );
            targets.sort_unstable();
            links.extend(targets.iter().map(|&j| (i, j)));
        }
        (rows, more, links)
    }

    /// A symbol graph node as JSON; a file's own node has no name and no lines.
    fn node(&self, id: u32) -> Value {
        let n = self.sg.node(id);
        let f = &self.sg.files()[n.file];
        let module = module_name(self.repo, &f.path);
        let hash = pointer::hex(&f.hash);
        match n.symbol {
            Some(k) => {
                let s = f.symbol(k);
                json!({
                    "name": s.name, "parent": s.parent, "kind": s.kind, "path": f.path,
                    "start": s.start, "end": s.end, "signature": s.signature,
                    "module": module, "exported": s.exported, "hash": hash,
                    "target": self.target(id), "pointer": self.pointer(id),
                })
            }
            None => json!({
                "name": null, "parent": null, "kind": "file", "path": f.path,
                "start": null, "end": null, "signature": null,
                "module": module, "exported": false, "hash": hash,
                "target": f.path, "pointer": f.path,
            }),
        }
    }

    /// A node's pointer line; a file's own node: its path.
    fn pointer(&self, id: u32) -> String {
        let n = self.sg.node(id);
        let f = &self.sg.files()[n.file];
        match n.symbol {
            Some(k) => {
                let s = f.symbol(k);
                let body = pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), None);
                pointer::format(&f.path, s.start, s.end, &body, &f.hash)
            }
            None => f.path.clone(),
        }
    }

    /// The target that names node `id` alone. A file's own node: its path. A symbol:
    /// `path:start-end#label`, `label` being its name or `Class.name`, then `#n` when it is the
    /// n-th symbol of the file with those lines and that label (n > 1).
    fn target(&self, id: u32) -> String {
        let n = self.sg.node(id);
        let f = &self.sg.files()[n.file];
        match n.symbol {
            Some(k) => symbol_target(f, k),
            None => f.path.clone(),
        }
    }

    /// The symbol node a target from `target` names, if `raw` is one.
    fn by_target(&self, raw: &str) -> Option<u32> {
        let sg = self.sg;
        // The path may hold `#` and `:`, the label `#`: try each `#` after `:start-end`.
        for (at, _) in raw.match_indices('#') {
            let Some((path, range)) = raw[..at].rsplit_once(':') else {
                continue;
            };
            let Some((Ok(start), Ok(end))) = range
                .split_once('-')
                .map(|(a, b)| (a.parse::<usize>(), b.parse::<usize>()))
            else {
                continue;
            };
            let Some(i) = sg.file_of(path) else {
                continue;
            };
            let rest = &raw[at + 1..];
            let wanted: Vec<(&str, usize)> = match rest.rsplit_once('#') {
                Some((l, n)) if n.parse::<usize>().is_ok_and(|n| n > 1) => {
                    vec![(rest, 1), (l, n.parse().unwrap_or(1))]
                }
                _ => vec![(rest, 1)],
            };
            for (l, nth) in wanted {
                let hit = sg.files()[i]
                    .symbols()
                    .enumerate()
                    .filter(|(_, x)| x.start == start && x.end == end && label(x) == l)
                    .nth(nth - 1);
                if let Some((k, _)) = hit {
                    return Some(sg.symbol_node(i, k));
                }
            }
        }
        None
    }

    /// Nodes sorted by path then line (a file's own node first), the first `MAX_LIST` as JSON.
    fn nodes(&self, ids: &[u32]) -> Vec<Value> {
        let mut ids = ids.to_vec();
        ids.sort_by_key(|&id| self.line_key(id));
        ids.iter().take(MAX_LIST).map(|&id| self.node(id)).collect()
    }

    fn line_key(&self, id: u32) -> (&str, usize, u32) {
        let n = self.sg.node(id);
        let f = &self.sg.files()[n.file];
        let line = n.symbol.map_or(0, |k| f.symbol(k).start);
        (f.path.as_str(), line, id)
    }

    fn modules(&self) -> Result<Value> {
        let modules = &self.repo.modules;
        let at: HashMap<&str, usize> = modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.as_str(), i))
            .collect();
        let of = |path: &str| self.repo.module_of(path).map(|m| at[m.name.as_str()]);
        let mut files = vec![0usize; modules.len()];
        let mut unassigned = 0;
        for f in self.view()?.iter().filter(|f| is_code(f)) {
            match of(&f.path) {
                Some(i) => files[i] += 1,
                None => unassigned += 1,
            }
        }
        let mut symbols = vec![0usize; modules.len()];
        let file_module: Vec<Option<usize>> = self.sg.files().iter().map(|f| of(&f.path)).collect();
        for (f, m) in self.sg.files().iter().zip(&file_module) {
            if let Some(i) = m {
                symbols[*i] += f.symbols().count();
            }
        }
        // (from, to) -> [imports, uses, declared]
        let mut edges: BTreeMap<(usize, usize), (usize, usize, bool)> = BTreeMap::new();
        for (from, to) in self.graph.edges() {
            if let (Some(a), Some(b)) = (of(from), of(to))
                && a != b
            {
                edges.entry((a, b)).or_default().0 += 1;
            }
        }
        for id in 0..self.sg.node_count() as u32 {
            let a = file_module[self.sg.node(id).file];
            for &t in self.sg.uses(id) {
                let b = file_module[self.sg.node(t).file];
                if let (Some(a), Some(b)) = (a, b)
                    && a != b
                {
                    edges.entry((a, b)).or_default().1 += 1;
                }
            }
        }
        for (a, m) in modules.iter().enumerate() {
            for need in m.requires.iter().chain(&m.uses) {
                if let Some(&b) = at.get(need.as_str())
                    && a != b
                {
                    edges.entry((a, b)).or_default().2 = true;
                }
            }
        }
        Ok(json!({
            "worktree": self.checkout.root,
            "adapter": self.repo.adapter().map(|a| a.name()),
            "modules": modules.iter().enumerate().map(|(i, m)| json!({
                "name": m.name, "kind": m.kind, "files": files[i], "symbols": symbols[i],
            })).collect::<Vec<_>>(),
            "edges": edges.iter().map(|(&(a, b), &(imports, uses, declared))| json!({
                "from": modules[a].name, "to": modules[b].name,
                "imports": imports, "uses": uses, "declared": declared,
            })).collect::<Vec<_>>(),
            "unassigned": unassigned,
        }))
    }

    fn module(&self, name: &str) -> Result<Value> {
        let modules = &self.repo.modules;
        if modules.is_empty() {
            return Err(self.repo.no_modules());
        }
        let Some(m) = modules.iter().find(|m| m.name == name) else {
            let names: Vec<&str> = modules.iter().map(|m| m.name.as_str()).collect();
            bail!("no module named {name}; modules: {}", names.join(", "));
        };
        let inside = |path: &str| self.repo.module_of(path).is_some_and(|o| o.name == m.name);
        let view = self.view()?;
        let own: Vec<&store::File> = view
            .iter()
            .filter(|f| is_code(f) && inside(&f.path))
            .collect();
        // Per other module (None: no module): edges into this one, edges out of it.
        let mut outside: BTreeMap<Option<String>, (usize, usize)> = BTreeMap::new();
        for f in &own {
            for p in self.graph.importers(&f.path) {
                if !inside(p) {
                    outside.entry(module_name(self.repo, p)).or_default().0 += 1;
                }
            }
            for p in self.graph.imports(&f.path) {
                if !inside(p) {
                    outside.entry(module_name(self.repo, p)).or_default().1 += 1;
                }
            }
        }
        let (rows, more, links) = self.rows(own.iter().copied(), MAX_FILES, true);
        let mut outside: Vec<(Option<String>, (usize, usize))> = outside.into_iter().collect();
        outside.sort_by(|a, b| {
            (b.1.0 + b.1.1)
                .cmp(&(a.1.0 + a.1.1))
                .then(a.0.is_none().cmp(&b.0.is_none()))
                .then(a.0.cmp(&b.0))
        });
        Ok(json!({
            "module": {
                "name": m.name, "kind": m.kind, "files": own.len(),
                "symbols": own.iter().map(|f| self.symbol_count(&f.path)).sum::<usize>(),
            },
            "files": rows.iter().map(|r| json!({
                "path": r.path, "kind": r.kind, "symbols": self.symbol_count(r.path),
                "in": r.ins, "out": r.outs,
            })).collect::<Vec<_>>(),
            "edges": links.iter().map(|&(i, j)| json!([i, j])).collect::<Vec<_>>(),
            "outside": outside.into_iter().map(|(module, (i, o))| json!({
                "module": module, "in": i, "out": o,
            })).collect::<Vec<_>>(),
            "more": more,
        }))
    }

    fn file(&self, raw: &str) -> Result<Value> {
        let path = crate::impact::target_path(raw);
        let id = crate::locate::worktree(self.store, self.checkout)?;
        let files = store::files_shared(self.store, id)?;
        let Some(f) = files.iter().find(|f| f.path == path) else {
            bail!("no file {path} in {}", self.checkout.root);
        };
        let mut symbols = Vec::new();
        if let Some(i) = self.sg.file_of(&path) {
            for (k, s) in self.sg.files()[i].symbols().enumerate() {
                let n = self.sg.symbol_node(i, k);
                symbols.push(json!({
                    "name": s.name, "parent": s.parent, "kind": s.kind,
                    "start": s.start, "end": s.end, "exported": s.exported,
                    "uses": self.sg.uses(n).len(), "used_by": self.sg.used_by(n).len(),
                    "target": self.target(n), "pointer": self.pointer(n),
                }));
            }
        }
        let imports = self.graph.imports(&path);
        let importers = self.graph.importers(&path);
        let list = |paths: &[&str]| -> Vec<Value> {
            paths
                .iter()
                .take(MAX_LIST)
                .map(|p| path_entry(self.repo, p))
                .collect()
        };
        Ok(json!({
            "worktree": self.checkout.root,
            "path": path,
            "module": module_name(self.repo, &path),
            "kind": f.kind,
            "lines": f.lines,
            "hash": pointer::hex(&f.hash),
            "symbols_total": symbols.len(),
            "symbols": symbols.into_iter().take(MAX_LIST).collect::<Vec<_>>(),
            "imports": list(&imports),
            "importers": list(&importers),
            "imports_total": imports.len(),
            "importers_total": importers.len(),
        }))
    }

    /// The nodes a target names, and whether it is a pointer whose hash is not the file's: a
    /// node's `target` (a path, the file's own node, or `path:start-end#label`), a pointer or
    /// `path:start-end` (the innermost symbol holding the range), `path:line` (the innermost
    /// symbol holding the line), a path, `Class.method`, or a name (top-level symbols, else
    /// methods).
    fn matches(&self, raw: &str) -> (Vec<u32>, bool) {
        let sg = self.sg;
        let innermost = |path: &str, start: usize, end: usize| -> Option<u32> {
            let i = sg.file_of(path)?;
            let best = sg.files()[i]
                .symbols()
                .enumerate()
                .filter(|(_, s)| s.start <= start && s.end >= end)
                .min_by_key(|(_, s)| s.end - s.start)
                .map(|(k, _)| sg.symbol_node(i, k));
            Some(best.unwrap_or(sg.file_node(i)))
        };
        if let Some(i) = sg.file_of(raw) {
            return (vec![sg.file_node(i)], false);
        }
        if let Some(id) = self.by_target(raw) {
            return (vec![id], false);
        }
        let raw = raw.trim();
        if let Ok(p) = pointer::parse(raw) {
            let stale = p.hash.as_ref().is_some_and(|h| {
                sg.file_of(&p.path)
                    .is_some_and(|i| !pointer::hex(&sg.files()[i].hash).starts_with(h.as_str()))
            });
            return (
                innermost(&p.path, p.start, p.end).into_iter().collect(),
                stale,
            );
        }
        let path = pointer::normalize(raw);
        if let Some((p, line)) = path.rsplit_once(':')
            && let Ok(line) = line.parse::<usize>()
            && sg.file_of(p).is_some()
        {
            return (innermost(p, line, line).into_iter().collect(), false);
        }
        if let Some(i) = sg.file_of(&path) {
            return (vec![sg.file_node(i)], false);
        }
        (crate::impact::named(sg, raw).0, false)
    }

    fn symbol(&self, raw: &str) -> Result<Value> {
        // Exported first, then by path and line, as `impact` orders its defining files.
        let (found, stale) = self.matches(raw);
        let files: HashSet<usize> = found.iter().map(|&id| self.sg.node(id).file).collect();
        // One file: its first match, the one `impact` answers for; several: none, the caller
        // picks.
        let chosen = match files.len() {
            1 => found.first().copied(),
            _ => None,
        };
        let (uses, used_by) = match chosen {
            Some(id) => (self.sg.uses(id), self.sg.used_by(id)),
            None => (&[][..], &[][..]),
        };
        Ok(json!({
            "worktree": self.checkout.root,
            "matches": found.iter().take(MAX_MATCHES).map(|&id| self.node(id)).collect::<Vec<_>>(),
            "matches_total": found.len(),
            "symbol": chosen.map(|id| self.node(id)),
            "stale": stale,
            "uses": self.nodes(uses),
            "used_by": self.nodes(used_by),
            "uses_total": uses.len(),
            "used_by_total": used_by.len(),
        }))
    }

    /// Symbols whose name holds `query` and files whose path does. `plain_names` (set by the
    /// page's listener for another computer): a name written as a string literal or a computed
    /// key (`computed_name`) is not searched, so a substring search cannot read its text out.
    fn find(&self, query: &str, limit: usize, plain_names: bool) -> Result<Value> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(json!({"symbols": [], "symbols_total": 0, "files": [], "files_total": 0}));
        }
        let sg = self.sg;
        let q = query.as_bytes();
        // Contents indexed in the current view only, whatever the graph was built from.
        let indexed: HashSet<i64> = self
            .view()?
            .iter()
            .filter(|f| f.indexed)
            .map(|f| f.blob_id)
            .collect();
        // (rank, not exported, name, path, start, node)
        let mut hits: Vec<(u8, bool, &str, &str, usize, u32)> = Vec::new();
        for (i, f) in sg.files().iter().enumerate() {
            if !indexed.contains(&f.blob) {
                continue;
            }
            for (k, s) in f.symbols().enumerate() {
                let name = s.name.as_bytes();
                if !contains_ignoring_case(name, q) || (plain_names && computed_name(&s.name)) {
                    continue;
                }
                let rank = if name.len() == q.len() {
                    0
                } else if name[..q.len()].eq_ignore_ascii_case(q) {
                    1
                } else {
                    2
                };
                hits.push((
                    rank,
                    !s.exported,
                    &s.name,
                    &f.path,
                    s.start,
                    sg.symbol_node(i, k),
                ));
            }
        }
        hits.sort_unstable();
        let symbols: Vec<Value> = hits.iter().take(limit).map(|h| self.node(h.5)).collect();
        let paths: Vec<&str> = sg
            .files()
            .iter()
            .filter(|f| contains_ignoring_case(f.path.as_bytes(), q))
            .map(|f| f.path.as_str())
            .collect();
        let files: Vec<Value> = paths
            .iter()
            .take(limit)
            .map(|p| {
                let mut v = path_entry(self.repo, p);
                v["target"] = json!(p);
                v
            })
            .collect();
        Ok(json!({
            "symbols": symbols, "symbols_total": hits.len(),
            "files": files, "files_total": paths.len(),
        }))
    }

    /// The whole view: `graph.modules`' answer (`modules`) without its adapter, then every code
    /// and test file, most connected first, at most `cap`, and the imports among those listed
    /// as flat index pairs.
    fn map(&self, modules: &Value, cap: usize) -> Result<Value> {
        let at: HashMap<&str, usize> = self
            .repo
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.as_str(), i))
            .collect();
        let view = self.view()?;
        let (rows, more, links) = self.rows(view.iter().filter(|f| is_code(f)), cap, false);
        let files: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "path": r.path,
                    "module": self.repo.module_of(r.path).map(|m| at[m.name.as_str()]),
                    "kind": r.kind,
                    "symbols": self.symbol_count(r.path),
                    "in": r.ins, "out": r.outs,
                })
            })
            .collect();
        let flat: Vec<Value> = links
            .iter()
            .flat_map(|&(i, j)| [Value::from(i), Value::from(j)])
            .collect();
        // Built by hand so the lists move into the answer: `json!` would copy them.
        let mut out = serde_json::Map::new();
        for key in ["worktree", "modules", "edges", "unassigned"] {
            out.insert(key.to_string(), modules[key].clone());
        }
        out.insert("files".to_string(), Value::Array(files));
        out.insert("links".to_string(), Value::Array(flat));
        out.insert("more".to_string(), Value::from(more));
        Ok(Value::Object(out))
    }
}

/// `graph.changed`: every path the working tree changed against `HEAD`, as `impact --changed`
/// finds them (`impact::against_head`), with its kind, in path order.
fn changed(store: &Store, checkout: &Checkout) -> Result<Value> {
    let files = store::files_shared(store, crate::locate::worktree(store, checkout)?)?;
    let head = git::head_files(checkout)?;
    let list: Vec<Value> = crate::impact::against_head(&head, &files)
        .into_iter()
        .map(|(path, before, now)| {
            let change = match (before, now) {
                (None, _) => "added",
                (_, None) => "deleted",
                _ => "modified",
            };
            let kind = now.map_or_else(|| store::kind_name(path), |f| f.kind.clone());
            json!({"path": path, "change": change, "kind": kind})
        })
        .collect();
    Ok(json!({"worktree": checkout.root, "files": list}))
}

/// The target of the file's `k`-th symbol: `path:start-end#label`, then `#n` when it is the n-th
/// symbol of the file with those lines and that label (n > 1).
pub(crate) fn symbol_target(f: &crate::symgraph::GraphFile, k: usize) -> String {
    let s = f.symbol(k);
    let l = label(s);
    let mut target = format!("{}:{}-{}#{l}", f.path, s.start, s.end);
    let before = f
        .symbols()
        .take(k)
        .filter(|x| x.start == s.start && x.end == s.end && label(x) == l)
        .count();
    if before > 0 {
        target.push_str(&format!("#{}", before + 1));
    }
    target
}

/// Whether `text` holds `part`, ignoring ASCII case (what `name LIKE '%part%'` matches).
fn contains_ignoring_case(text: &[u8], part: &[u8]) -> bool {
    text.len() >= part.len()
        && text
            .windows(part.len())
            .any(|w| w.eq_ignore_ascii_case(part))
}

/// Whether a symbol's name is not a name but text the author wrote as a string literal or a
/// computed key (a TS method `"key"()` or `["key"]()`), which another computer is not given
/// (second look W2).
pub fn computed_name(name: &str) -> bool {
    name.starts_with(['[', '"', '\'', '`'])
}

/// Whether the file is code or a test, the kinds the graphs hold.
pub(crate) fn is_code(f: &store::File) -> bool {
    f.kind == "code" || f.kind == "test"
}

/// A symbol's name, or a method's `Class.name`.
fn label(s: &store::StoredSymbol) -> String {
    crate::impact::label(&s.name, s.parent.as_deref())
}

fn plural(n: u64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The text a `beacon graph` command prints for a method's JSON answer.
pub fn render(method: &str, v: &Value) -> String {
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    match method {
        "graph.modules" => {
            let modules = arr(&v["modules"]);
            if modules.is_empty() {
                let why = match v["adapter"].as_str() {
                    Some(a) => format!("the {a} adapter found none"),
                    None => "no profile with a module adapter".to_string(),
                };
                out.push(format!(
                    "no modules ({why}); {} code and test files",
                    n(v, "unassigned")
                ));
                return out.join("\n");
            }
            out.push(format!("modules ({}):", modules.len()));
            for m in &modules {
                let kind = m["kind"]
                    .as_str()
                    .map_or(String::new(), |k| format!("{k}, "));
                out.push(format!(
                    "  {}  ({kind}{}, {})",
                    m["name"].as_str().unwrap_or_default(),
                    plural(n(m, "files"), "code file"),
                    plural(n(m, "symbols"), "symbol")
                ));
            }
            let edges = arr(&v["edges"]);
            // `undeclared` only means something when the profile gives needs.
            let needs = edges.iter().any(|e| e["declared"] == json!(true));
            out.push(format!("edges ({}):", edges.len()));
            for e in &edges {
                let mut line = format!(
                    "  {} -> {}  ({} imports, {} uses)",
                    e["from"].as_str().unwrap_or_default(),
                    e["to"].as_str().unwrap_or_default(),
                    n(e, "imports"),
                    n(e, "uses")
                );
                if needs && e["declared"] != json!(true) {
                    line.push_str("  undeclared");
                }
                out.push(line);
            }
            out.push(format!(
                "unassigned: {} in no module",
                plural(n(v, "unassigned"), "code or test file")
            ));
        }
        "graph.module" => {
            let m = &v["module"];
            let kind = m["kind"]
                .as_str()
                .map_or(String::new(), |k| format!(" ({k})"));
            out.push(format!(
                "module {}{kind}: {}, {}",
                m["name"].as_str().unwrap_or_default(),
                plural(n(m, "files"), "code file"),
                plural(n(m, "symbols"), "symbol")
            ));
            let files = arr(&v["files"]);
            out.push(format!(
                "files with imports ({}):",
                files.len() as u64 + n(v, "more")
            ));
            for f in &files {
                out.push(format!(
                    "  {}  ({}, {}, in {}, out {})",
                    f["path"].as_str().unwrap_or_default(),
                    f["kind"].as_str().unwrap_or_default(),
                    plural(n(f, "symbols"), "symbol"),
                    n(f, "in"),
                    n(f, "out")
                ));
            }
            if n(v, "more") > 0 {
                out.push(format!("  … {} more", n(v, "more")));
            }
            let edges = arr(&v["edges"]);
            if !edges.is_empty() {
                out.push(format!("imports among them ({}):", edges.len()));
                for e in &edges {
                    let path = |i: &Value| {
                        files
                            .get(i.as_u64().unwrap_or(0) as usize)
                            .and_then(|f| f["path"].as_str())
                            .unwrap_or_default()
                            .to_string()
                    };
                    out.push(format!("  {} -> {}", path(&e[0]), path(&e[1])));
                }
            }
            let outside = arr(&v["outside"]);
            if !outside.is_empty() {
                out.push("across its border:".to_string());
                for o in &outside {
                    out.push(format!(
                        "  {}  in {}, out {}",
                        o["module"].as_str().unwrap_or("(no module)"),
                        n(o, "in"),
                        n(o, "out")
                    ));
                }
            }
        }
        "graph.file" => {
            let module = v["module"]
                .as_str()
                .map_or(String::new(), |m| format!("module {m}, "));
            out.push(format!(
                "{}  ({module}{}, {})",
                v["path"].as_str().unwrap_or_default(),
                v["kind"].as_str().unwrap_or_default(),
                plural(n(v, "lines"), "line")
            ));
            let symbols = arr(&v["symbols"]);
            out.push(format!("symbols ({}):", n(v, "symbols_total")));
            for s in &symbols {
                out.push(format!(
                    "  {}  uses {}, used by {}",
                    s["pointer"].as_str().unwrap_or_default(),
                    n(s, "uses"),
                    n(s, "used_by")
                ));
            }
            more_line(&mut out, symbols.len(), n(v, "symbols_total"));
            for (key, total) in [
                ("imports", "imports_total"),
                ("importers", "importers_total"),
            ] {
                let list = arr(&v[key]);
                out.push(format!("{key} ({}):", n(v, total)));
                for p in &list {
                    let module = p["module"]
                        .as_str()
                        .map_or(String::new(), |m| format!("  ({m})"));
                    out.push(format!(
                        "  {}{module}",
                        p["path"].as_str().unwrap_or_default()
                    ));
                }
                more_line(&mut out, list.len(), n(v, total));
            }
        }
        "graph.symbol" => {
            let pointer = |v: &Value| v["pointer"].as_str().unwrap_or_default().to_string();
            let matches = arr(&v["matches"]);
            if v["symbol"].is_null() {
                if matches.is_empty() {
                    out.push("no symbol matches".to_string());
                } else {
                    out.push("several files define it; ask for one by its pointer:".to_string());
                    for m in &matches {
                        out.push(format!("  {}", pointer(m)));
                    }
                    more_line(&mut out, matches.len(), n(v, "matches_total"));
                }
                return out.join("\n");
            }
            if v["stale"] == json!(true) {
                out.push(format!(
                    "stale pointer: {} changed since it was made; answered for the lines it names now",
                    v["symbol"]["path"].as_str().unwrap_or_default()
                ));
            }
            out.push(pointer(&v["symbol"]));
            for (key, total, title) in [
                ("uses", "uses_total", "uses"),
                ("used_by", "used_by_total", "used by"),
            ] {
                let list = arr(&v[key]);
                out.push(format!("{title} ({}):", n(v, total)));
                for node in &list {
                    out.push(format!("  {}", pointer(node)));
                }
                more_line(&mut out, list.len(), n(v, total));
            }
            // The other symbols of the same file the target matched.
            let total = n(v, "matches_total");
            if total > 1 {
                let chosen = &v["symbol"]["target"];
                out.push(format!("other matches in this file ({}):", total - 1));
                let others: Vec<&Value> =
                    matches.iter().filter(|m| &m["target"] != chosen).collect();
                for m in &others {
                    out.push(format!("  {}", pointer(m)));
                }
                more_line(&mut out, others.len(), total - 1);
            }
        }
        "graph.find" => {
            let symbols = arr(&v["symbols"]);
            out.push(format!("symbols ({}):", n(v, "symbols_total")));
            for s in &symbols {
                out.push(format!("  {}", s["pointer"].as_str().unwrap_or_default()));
            }
            more_line(&mut out, symbols.len(), n(v, "symbols_total"));
            let files = arr(&v["files"]);
            out.push(format!("files ({}):", n(v, "files_total")));
            for f in &files {
                let module = f["module"]
                    .as_str()
                    .map_or(String::new(), |m| format!("  ({m})"));
                out.push(format!(
                    "  {}{module}",
                    f["path"].as_str().unwrap_or_default()
                ));
            }
            more_line(&mut out, files.len(), n(v, "files_total"));
        }
        "graph.map" => {
            // The lists can be long: read them in place.
            let list = |k: &str| v[k].as_array().map_or(&[][..], Vec::as_slice);
            let (files, modules) = (list("files"), list("modules"));
            out.push(format!(
                "{}, {}, {}, {} left out",
                plural(modules.len() as u64, "module"),
                plural(files.len() as u64, "code or test file"),
                plural(list("links").len() as u64 / 2, "link"),
                n(v, "more")
            ));
            if !files.is_empty() {
                let shown = files.len().min(MAP_TEXT_FILES);
                out.push(format!("most connected ({shown}):"));
                for f in files.iter().take(MAP_TEXT_FILES) {
                    let module = f["module"]
                        .as_u64()
                        .and_then(|i| modules.get(i as usize))
                        .map_or(String::new(), |m| {
                            format!("module {}, ", m["name"].as_str().unwrap_or_default())
                        });
                    out.push(format!(
                        "  {}  ({module}{}, in {}, out {})",
                        f["path"].as_str().unwrap_or_default(),
                        f["kind"].as_str().unwrap_or_default(),
                        n(f, "in"),
                        n(f, "out")
                    ));
                }
            }
        }
        "graph.board" => return crate::board::render(v),
        "graph.changed" => {
            let files = arr(&v["files"]);
            if files.is_empty() {
                out.push("nothing changed against HEAD".to_string());
            }
            for f in &files {
                out.push(format!(
                    "{}  {}",
                    f["change"].as_str().unwrap_or_default(),
                    f["path"].as_str().unwrap_or_default()
                ));
            }
        }
        _ => out.push(v.to_string()),
    }
    out.join("\n")
}

fn more_line(out: &mut Vec<String>, shown: usize, total: u64) {
    if total > shown as u64 {
        out.push(format!("  … {} more", total - shown as u64));
    }
}
