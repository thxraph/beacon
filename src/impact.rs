//! `impact`: the files that import a file or a symbol and the tests that cover it, from the
//! import graph of one worktree's view. See docs/architecture.md#impact.

mod changed;

#[cfg(test)]
pub(crate) use changed::BEFORE_TEXT;
pub(crate) use changed::{against_head, changed_json};

use crate::git::{Checkout, Reader, SharedReader};
use crate::imports::Imports;
use crate::locate::{file_text, worktree};
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use crate::symgraph::SymbolGraph;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// The target that asks for the uncommitted change against `HEAD` (`beacon impact --changed`):
/// no path or symbol name starts with `--`.
pub const CHANGED: &str = "--changed";
/// Most tests listed and put in the `run:` command.
const MAX_TESTS: usize = 20;
/// Most defining files shown for a symbol.
const MAX_DEFINERS: usize = 5;
/// Most files named by text for a symbol nothing resolved uses (decision 0083).
const MAX_MENTIONS: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub target: String,
    #[serde(default)]
    pub budget: Option<usize>,
    /// The largest budget, after the default is worked out (MCP calls; decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
    /// For `--changed`: the revision to compare against instead of `HEAD`.
    #[serde(default)]
    pub base: Option<String>,
}

/// Which files import which, for one worktree's view.
#[derive(Debug, Default)]
pub struct Graph {
    /// The view's paths, sorted.
    paths: Vec<String>,
    /// For each path, the indexes of the paths that import it, sorted, without repeats.
    importers: Vec<Vec<u32>>,
    /// For each path, the indexes of the paths it imports, sorted, without repeats.
    imports: Vec<Vec<u32>>,
    /// For each path, where its specifiers start in `spec_hashes` and `spec_targets`; one more
    /// at the end.
    spec_at: Vec<u32>,
    /// Each path's specifiers that resolve, by the hash of the text as written (`spec_hash`),
    /// sorted per path, without repeats.
    spec_hashes: Vec<u64>,
    /// Beside each, the path index it resolves to, with `WHOLE` set when the specifier names
    /// that file as a whole (`imports::Resolver::resolve`).
    spec_targets: Vec<u32>,
    /// The outside packages the view's files import (`imports::Outside`), by name.
    packages: Vec<String>,
    /// (path index, index in `packages`) for each file importing a package, sorted, without
    /// repeats (decision 0080).
    outside: Vec<(u32, u32)>,
}

/// In `Graph::spec_targets`: the specifier names the file as a whole.
const WHOLE: u32 = 1 << 31;

/// A specifier's hash, the key of `Graph::resolved`. Two specifiers of one file that hash alike
/// (64 bits) would share an answer.
fn spec_hash(spec: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    h.write(spec.as_bytes());
    h.finish()
}

impl Graph {
    /// Builds the graph from the stored import edges of the worktree's view.
    pub fn build(store: &Store, checkout: &Checkout) -> Result<Graph> {
        Graph::build_with(store, checkout, &|_| false)
    }

    /// `build`, never opening a file `never` matches (the profile's `never_index`) for the
    /// outside packages' manifests (decision 0080, audit 47).
    pub fn build_with(
        store: &Store,
        checkout: &Checkout,
        never: &dyn Fn(&str) -> bool,
    ) -> Result<Graph> {
        let id = worktree(store, checkout)?;
        let mut files = store::files(store, id)?;
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let paths: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let index: HashMap<&str, u32> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.as_str(), i as u32))
            .collect();
        let mut importers: Vec<Vec<u32>> = vec![Vec::new(); files.len()];
        let mut specs: Vec<Vec<(u64, u32)>> = vec![Vec::new(); files.len()];
        let mut names: HashMap<String, u32> = HashMap::new();
        let mut outside: Vec<(u32, u32)> = Vec::new();
        each_resolved(
            store,
            checkout,
            id,
            &files,
            &paths,
            |from, spec, to, whole| {
                let at = index[to];
                let target = if whole { at | WHOLE } else { at };
                specs[from as usize].push((spec_hash(spec), target));
                if to != files[from as usize].path {
                    importers[at as usize].push(from);
                }
            },
            Some((never, &mut |from, package| {
                let n = names.len() as u32;
                let p = *names.entry(package.to_string()).or_insert(n);
                outside.push((from, p));
            })),
        )?;
        outside.sort_unstable();
        outside.dedup();
        let mut packages = vec![String::new(); names.len()];
        for (name, p) in names {
            packages[p as usize] = name;
        }
        let mut spec_at = Vec::with_capacity(files.len() + 1);
        let (mut spec_hashes, mut spec_targets) = (Vec::new(), Vec::new());
        for mut list in specs {
            spec_at.push(spec_hashes.len() as u32);
            list.sort_unstable();
            list.dedup_by_key(|(h, _)| *h);
            for (h, t) in list {
                spec_hashes.push(h);
                spec_targets.push(t);
            }
        }
        spec_at.push(spec_hashes.len() as u32);
        spec_hashes.shrink_to_fit();
        spec_targets.shrink_to_fit();
        let mut imports: Vec<Vec<u32>> = vec![Vec::new(); files.len()];
        for (to, list) in importers.iter_mut().enumerate() {
            list.sort_unstable();
            list.dedup();
            for &from in list.iter() {
                imports[from as usize].push(to as u32);
            }
        }
        Ok(Graph {
            paths: files.into_iter().map(|f| f.path).collect(),
            importers,
            imports,
            spec_at,
            spec_hashes,
            spec_targets,
            packages,
            outside,
        })
    }

    /// The outside packages the file at path index `i` imports (decision 0080).
    pub fn packages_at(&self, i: usize) -> impl Iterator<Item = &str> + '_ {
        let first = self.outside.partition_point(|&(f, _)| (f as usize) < i);
        self.outside[first..]
            .iter()
            .take_while(move |&&(f, _)| f as usize == i)
            .map(|&(_, p)| self.packages[p as usize].as_str())
    }

    /// The index of `path` among the view's paths.
    pub fn path_index(&self, path: &str) -> Option<usize> {
        self.paths.binary_search_by(|p| p.as_str().cmp(path)).ok()
    }

    /// How many paths the view has.
    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    /// The path at path index `i`.
    pub fn path(&self, i: usize) -> &str {
        &self.paths[i]
    }

    /// The path indexes of the files that import the file at path index `i`, sorted.
    pub fn importers_at(&self, i: usize) -> &[u32] {
        &self.importers[i]
    }

    /// The path indexes of the files the file at path index `i` imports, sorted.
    pub fn imports_at(&self, i: usize) -> &[u32] {
        &self.imports[i]
    }

    /// What a specifier written in the file at path index `from` resolved to when the graph was
    /// built (`resolve`), as a path index. `None` for a specifier that resolves to nothing or
    /// that the file's import edges do not hold.
    pub fn resolved(&self, from: usize, spec: &str) -> Option<usize> {
        self.resolved_whole(from, spec).map(|(at, _)| at)
    }

    /// `resolved`, and whether the specifier names the file as a whole (a Rust path naming a
    /// module's file), so that a binding of it is a namespace.
    pub fn resolved_whole(&self, from: usize, spec: &str) -> Option<(usize, bool)> {
        let range = self.spec_at[from] as usize..self.spec_at[from + 1] as usize;
        let i = self.spec_hashes[range.clone()]
            .binary_search(&spec_hash(spec))
            .ok()?;
        let t = self.spec_targets[range.start + i];
        Some(((t & !WHOLE) as usize, t & WHOLE != 0))
    }

    /// The resolved specifiers of the file `path`, each as (path index, whether it names the
    /// file as a whole).
    fn specs_of(&self, path: &str) -> impl Iterator<Item = (usize, bool)> + '_ {
        let range = match self.path_index(path) {
            Some(i) => self.spec_at[i] as usize..self.spec_at[i + 1] as usize,
            None => 0..0,
        };
        self.spec_targets[range]
            .iter()
            .map(|&t| ((t & !WHOLE) as usize, t & WHOLE != 0))
    }

    /// Whether `from` has a specifier naming `to` as a whole (Rust's `mod name;`).
    pub fn declares(&self, from: &str, to: &str) -> bool {
        let to = self.path_index(to);
        self.specs_of(from)
            .any(|(at, whole)| whole && Some(at) == to)
    }

    /// Whether `path` has a specifier resolving to another file that does not name it as a
    /// whole: an import of an item (`pub use store::fixture`).
    pub fn imports_items(&self, path: &str) -> bool {
        let own = self.path_index(path);
        self.specs_of(path)
            .any(|(at, whole)| !whole && Some(at) != own)
    }

    /// The files `path` imports, sorted.
    pub fn imports(&self, path: &str) -> Vec<&str> {
        match self.paths.binary_search_by(|p| p.as_str().cmp(path)) {
            Ok(i) => self.imports[i]
                .iter()
                .map(|&j| self.paths[j as usize].as_str())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Every import edge as (importing file, imported file), by importing file.
    pub fn edges(&self) -> impl Iterator<Item = (&str, &str)> {
        self.imports
            .iter()
            .enumerate()
            .flat_map(move |(from, list)| {
                list.iter()
                    .map(move |&to| (self.paths[from].as_str(), self.paths[to as usize].as_str()))
            })
    }

    /// The files that import `path`, sorted.
    pub fn importers(&self, path: &str) -> Vec<&str> {
        match self.paths.binary_search_by(|p| p.as_str().cmp(path)) {
            Ok(i) => self.importers[i]
                .iter()
                .map(|&j| self.paths[j as usize].as_str())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// What `each_resolved` does with the edges that resolve to no file: the files never to open
/// (the profile's `never_index`), and the callback for those that name an outside package.
type Miss<'m> = Option<(&'m dyn Fn(&str) -> bool, &'m mut dyn FnMut(u32, &str))>;

/// Calls `hit(from, specifier, to, whole)` for each import edge of the view's `files` (in path
/// order) that resolves to a path of `paths`, `from` being the importing file's index in
/// `files`, by the resolver of the importing file's language (`imports`). `paths` may hold
/// paths that `files` does not (a deleted file, to find what imported it). With `miss`, calls
/// `miss(from, package)` for each edge that resolves to none of them and names an outside
/// package the view's manifests declare (`imports::Outside`, decision 0080); a Python name whose
/// first segment or whole module path resolves from the importing file is the repo's own, not a
/// package (audit 47).
fn each_resolved(
    store: &Store,
    checkout: &Checkout,
    id: i64,
    files: &[File],
    paths: &HashSet<&str>,
    mut hit: impl FnMut(u32, &str, &str, bool),
    mut miss: Miss,
) -> Result<()> {
    let mut by_blob: Vec<(i64, u32)> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.blob_id, i as u32))
        .collect();
    by_blob.sort_unstable();
    let context = crate::imports::Context::read(store, checkout, files, paths)?;
    let resolver = context.resolver(files);
    let outside = match &miss {
        Some((never, _)) => Some(crate::imports::Outside::read(
            checkout, files, paths, never,
        )?),
        None => None,
    };
    let mut stmt = store.conn.prepare(
        "SELECT blob_id, target FROM import_edge WHERE blob_id IN
             (SELECT b.id FROM view v JOIN blob b ON b.hash = v.hash WHERE v.worktree_id = ?1)",
    )?;
    let rows = stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut buf = String::new();
    for row in rows {
        let (blob, spec) = row?;
        let first = by_blob.partition_point(|(b, _)| *b < blob);
        for &(_, from) in by_blob[first..].iter().take_while(|(b, _)| *b == blob) {
            let path = files[from as usize].path.as_str();
            if let Some((to, whole)) = resolver.resolve(from as usize, path, &spec, paths, &mut buf)
            {
                hit(from, &spec, to, whole);
            } else if let (Some((_, miss)), Some(outside)) = (miss.as_mut(), &outside)
                && let Some(package) = outside.package(path, &spec)
                && !(crate::imports::of(path) == Some(Imports::Python) && {
                    // The repo's own when its first segment, or the whole module path (a
                    // namespace package has no file of its own), resolves from the file.
                    let whole = spec
                        .strip_prefix(crate::imports::PYTHON_STATEMENT)
                        .unwrap_or(&spec);
                    [package, whole].iter().any(|s| {
                        resolver
                            .resolve(from as usize, path, s, paths, &mut buf)
                            .is_some()
                    })
                })
            {
                miss(from, package);
            }
        }
    }
    Ok(())
}

/// For each of `gone` (paths `HEAD` has and the view does not), the files of the view (`files`,
/// in path order) whose import specifiers resolve to it when it is counted among the view's
/// paths: what imported it before it was deleted or moved. Each list in path order.
fn importers_of_gone<'f>(
    store: &Store,
    checkout: &Checkout,
    files: &'f [File],
    gone: &[&str],
) -> Result<HashMap<String, Vec<&'f str>>> {
    let mut out: HashMap<String, Vec<&str>> = HashMap::new();
    if gone.is_empty() {
        return Ok(out);
    }
    let mut paths: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    paths.extend(gone.iter().copied());
    let id = worktree(store, checkout)?;
    let importer = |from: u32, _: &str, to: &str, _: bool| {
        if gone.contains(&to) {
            out.entry(to.to_string())
                .or_default()
                .push(files[from as usize].path.as_str());
        }
    };
    each_resolved(store, checkout, id, files, &paths, importer, None)?;
    for list in out.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    Ok(out)
}

/// The folder of a repo-relative path: `""` at the root.
pub(crate) fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// `rel` written in the folder `dir`, with `.`, `..` and empty segments resolved, into `buf`;
/// `None` above the repo root.
pub(crate) fn normalize_into(dir: &str, rel: &str, buf: &mut String) -> Option<()> {
    buf.clear();
    for seg in dir.split('/').chain(rel.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                if buf.is_empty() {
                    return None;
                }
                buf.truncate(buf.rfind('/').unwrap_or(0));
            }
            s => {
                if !buf.is_empty() {
                    buf.push('/');
                }
                buf.push_str(s);
            }
        }
    }
    Some(())
}

/// The file of the view a specifier written in `from` names: a relative path, tried as
/// written, with `.js`/`.jsx` replaced by `.ts`/`.tsx` (`.mjs`/`.cjs` by `.mts`/`.cts`), with
/// an extension added, or as a folder's index; or a workspace package name for its entry file,
/// or a sub-path of one for the file it names inside the package's folder, else inside its
/// `src/` folder (an `exports` map pointing at built files), tried the same way, else for the
/// entry file. Anything else is not resolved. `buf` is scratch space.
pub fn resolve<'a>(
    from: &str,
    spec: &str,
    paths: &HashSet<&'a str>,
    entries: &'a HashMap<String, String>,
    buf: &mut String,
) -> Option<&'a str> {
    if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
        return file_at(dir_of(from), spec, paths, buf);
    }
    if let Some(entry) = entries.get(spec) {
        return Some(entry);
    }
    let (at, entry) = spec
        .match_indices('/')
        .find_map(|(i, _)| entries.get(&spec[..i]).map(|e| (i, e)))?;
    let dir = ENTRY_FILES
        .iter()
        .find_map(|e| entry.strip_suffix(e))
        .map_or("", |d| d.trim_end_matches('/'));
    let rest = &spec[at + 1..];
    file_at(dir, rest, paths, buf)
        .or_else(|| file_at(dir, &format!("src/{rest}"), paths, buf))
        .or(Some(entry))
}

/// A workspace package's entry file, the first of these its folder holds.
pub(crate) const ENTRY_FILES: [&str; 4] = ["src/index.ts", "src/index.tsx", "index.ts", "index.js"];

/// The file of `paths` the relative path `rel` names from the folder `dir`, tried as written,
/// with `.js`/`.jsx` replaced by `.ts`/`.tsx` (`.mjs`/`.cjs` by `.mts`/`.cts`), with an
/// extension added, or as a folder's index.
pub(crate) fn file_at<'a>(
    dir: &str,
    rel: &str,
    paths: &HashSet<&'a str>,
    buf: &mut String,
) -> Option<&'a str> {
    normalize_into(dir, rel, buf)?;
    let base = buf.len();
    let try_with = |buf: &mut String, keep: usize, end: &str| -> Option<&'a str> {
        buf.truncate(keep);
        buf.push_str(end);
        paths.get(buf.as_str()).copied()
    };
    if let Some(hit) = try_with(buf, base, "") {
        return Some(hit);
    }
    // `.mjs` and `.cjs` name `.mts` and `.cts` files (fourth audit L1).
    for (js, tss) in [
        (".js", &[".ts", ".tsx"][..]),
        (".jsx", &[".ts", ".tsx"]),
        (".mjs", &[".mts"]),
        (".cjs", &[".cts"]),
    ] {
        if buf.ends_with(js) {
            let stem = base - js.len();
            for ts in tss {
                if let Some(hit) = try_with(buf, stem, ts) {
                    return Some(hit);
                }
            }
            // Back to the path as written.
            buf.truncate(stem);
            buf.push_str(js);
        }
    }
    for ext in [".ts", ".tsx", ".js", ".jsx", ".mjs"] {
        if let Some(hit) = try_with(buf, base, ext) {
            return Some(hit);
        }
    }
    buf.truncate(base);
    if base > 0 {
        buf.push('/');
    }
    let folder = buf.len();
    for index in ["index.ts", "index.tsx", "index.js"] {
        if let Some(hit) = try_with(buf, folder, index) {
            return Some(hit);
        }
    }
    None
}

/// An importer or user: its path and, for a symbol, its `Class.name` label and lines.
type User = (String, Option<(String, usize, usize)>);

/// What one file or symbol contributes to the answer.
struct Section {
    /// Its path line, or a symbol's pointer line.
    head: String,
    path: String,
    /// The line before the list: who imports or uses it, or that nothing does.
    count: String,
    /// Importers or users, non-test ones first.
    list: Vec<String>,
    /// The same, each as its path and, for a symbol, its `Class.name` label and lines.
    users: Vec<User>,
    /// Neither importers or users nor tests.
    nothing: bool,
    /// `imports` for a file, `uses` for a symbol.
    verb: &'static str,
    /// Tests to run, with why each is there.
    tests: Vec<(String, &'static str)>,
}

pub fn impact(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    t: &Target,
) -> Result<String> {
    impact_with(
        store,
        checkout,
        repo,
        graph,
        &mut || Ok(Arc::new(SymbolGraph::build(store, checkout, graph)?)),
        &crate::occurrences::Texts::default(),
        t,
    )
}

/// The path a target names: a pointer's path, or the target made repo-relative with `/`.
pub fn target_path(raw: &str) -> String {
    match pointer::parse(raw) {
        Ok(p) => p.path,
        Err(_) => pointer::normalize(raw),
    }
}

/// The symbol nodes `raw` names (`name`, or a qualified name `locate::qualified` splits:
/// `Class.method`, `Type::item`, `Class#m`, `$obj->m`, `Ns\Class`), found exactly (case
/// included): for a plain name the top-level symbols when there are any, else methods. Exported
/// first, then by path and line. Also whether they are top-level symbols, so their users are
/// resolved ones. `impact` and `graph.symbol` both look names up here.
pub fn named(sg: &SymbolGraph, raw: &str) -> (Vec<u32>, bool) {
    let (parent, name) = match crate::locate::qualified(raw) {
        Some(q) => (q.parent, q.name),
        None => (None, raw),
    };
    // (not top-level, not exported, path, start, node)
    let mut found: Vec<(bool, bool, &str, usize, u32)> = Vec::new();
    for (i, f) in sg.files().iter().enumerate() {
        for (k, s) in f.symbols().enumerate() {
            if s.name == name && (parent.is_none() || s.parent.as_deref() == parent) {
                let id = sg.symbol_node(i, k);
                found.push((s.parent.is_some(), !s.exported, &f.path, s.start, id));
            }
        }
    }
    let resolved = parent.is_none() && found.iter().any(|f| !f.0);
    if resolved {
        found.retain(|f| !f.0);
    }
    found.sort_unstable_by_key(|f| (f.1, f.2, f.3, f.4));
    (found.into_iter().map(|f| f.4).collect(), resolved)
}

/// `impact`, with the symbol graph from `symbols`, asked for only when the target is a symbol,
/// and the file contents `contents` keeps (the daemon's, shared with `occurrences`), read only
/// when nothing resolved uses a symbol (decision 0083).
pub fn impact_with(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    contents: &crate::occurrences::Texts,
    t: &Target,
) -> Result<String> {
    let budget = crate::budget::capped(t.budget.unwrap_or(repo.budget()), t.cap);
    if t.target.trim() == CHANGED {
        let base = t.base.as_deref();
        return changed::changed(store, checkout, repo, graph, symbols, budget, base);
    }
    let files = store::files_shared(store, worktree(store, checkout)?)?;
    let raw = t.target.trim();
    let path = target_path(raw);
    let target = file_in(&files, &path);
    // The symbol graph: for a symbol, and for a file of a language whose files may hold test
    // code, which only the graph tells (Rust's test modules and inline tests).
    let sg = match target {
        Some(f) if !test_code_language(&f.path) => None,
        _ => Some(symbols()?),
    };
    let is_test = |p: &str| is_test_in(&files, p) || test_file_in(sg.as_deref(), p);
    let inline_of = |p: &str| inline_in(sg.as_deref(), p);

    let mut first = String::new();
    let mut sections = Vec::new();
    // The files naming a symbol nothing resolved uses, by text, and the section they go in;
    // the bytes the by-text clauses add to the count lines (decision 0083).
    let mut mentions: Option<(usize, Vec<(&str, usize)>)> = None;
    let mut extra = 0;
    if target.is_some() {
        let direct = graph.importers(&path);
        sections.push(section(
            file_head(repo, &path),
            &path,
            direct,
            &files,
            graph,
            (&is_test, &inline_of, sg.as_deref()),
            inline_of(&path),
        ));
    } else {
        let sg = sg.as_deref().expect("built for a symbol");
        let (found, resolved) = named(sg, raw);
        // One section per defining file, for its first symbol of the name.
        let mut seen = HashSet::new();
        let definers: Vec<u32> = found
            .iter()
            .copied()
            .filter(|&id| seen.insert(sg.node(id).file))
            .collect();
        if definers.is_empty() {
            return Ok(format!("no file or symbol matches {raw}"));
        }
        let name = crate::locate::qualified(raw).map_or(raw, |q| q.name);
        // What the language of each defining file shown sees, one line each in their order
        // (fifth audit R5); a file with no imports (SQL) is answered as TypeScript's is.
        let mut langs: Vec<Imports> = Vec::new();
        for &id in definers.iter().take(MAX_DEFINERS) {
            let l = crate::imports::of(&sg.files()[sg.node(id).file].path)
                .unwrap_or(Imports::TypeScript);
            if !langs.contains(&l) {
                langs.push(l);
            }
        }
        let seen = langs
            .iter()
            .map(|l| l.seen())
            .collect::<Vec<_>>()
            .join("\n");
        // Rust's `Type::name` uses are resolved (decision 0063), for an item of a type or
        // trait: an inline module's items are not (audit 29 A).
        let owner = crate::locate::qualified(raw)
            .and_then(|q| q.parent)
            .unwrap_or("Type");
        let typed = definers.iter().take(MAX_DEFINERS).any(|&id| {
            let node = sg.node(id);
            let file = &sg.files()[node.file];
            let parent = node
                .symbol
                .and_then(|k| file.symbols().nth(k))
                .and_then(|s| s.parent.as_deref());
            crate::imports::of(&file.path).is_some_and(|l| l.type_members())
                && parent
                    .is_some_and(|p| !file.symbols().any(|m| m.kind == "module" && m.name == p))
        });
        // Rust's `self.m()` and `Self::m()` too (decision 0069), and a trait's items through
        // the types and traits inheriting it (decision 0070).
        let rust = format!(
            "its uses as {owner}::{name} and through self and Self, also through the types and traits inheriting it"
        );
        first = if resolved {
            seen
        } else if typed && langs.iter().all(|l| l.type_members()) {
            format!("resolved: {rust}; approximate: users of its type that mention {name}; {seen}")
        } else {
            // The uses through the receiver and the class's name of each language shown that
            // has them (decisions 0051 and 0069); beside another language, each names its own
            // (twelfth audit T5).
            let alone = langs.len() == 1;
            let mut clauses = String::new();
            for (lang, words) in langs.iter().filter_map(|l| l.member_uses()) {
                if alone {
                    clauses.push_str(&format!(", and its uses through {words}"));
                } else {
                    clauses.push_str(&format!(", and in {lang} its uses through {words}"));
                }
            }
            if typed {
                clauses.push_str(&format!(", and in Rust {rust}"));
            }
            format!("approximate: users of its class that mention {name}{clauses}; {seen}")
        };
        if definers.len() > MAX_DEFINERS {
            first.push_str(&format!(
                "\n… {} more files define {name}",
                definers.len() - MAX_DEFINERS
            ));
        }
        let mut texts = Texts::default();
        for &id in definers.iter().take(MAX_DEFINERS) {
            sections.push(node_section(
                checkout,
                &files,
                graph,
                sg,
                (&is_test, &inline_of, Some(sg)),
                id,
                &mut texts,
            )?);
        }
        // Nothing resolved uses a symbol shown: the name by text, so a "nothing uses it" is
        // never silent (decision 0083). Answers with users are left as they were.
        if sections
            .iter()
            .any(|s| s.verb == "uses" && s.users.is_empty())
        {
            let defined: Vec<(&str, usize, usize)> = found
                .iter()
                .filter_map(|&id| {
                    let n = sg.node(id);
                    let f = &sg.files()[n.file];
                    let s = f.symbols().nth(n.symbol?)?;
                    Some((f.path.as_str(), s.start, s.end))
                })
                .collect();
            let outside = match defined.len() {
                1 => "outside its definition",
                _ => "outside its definitions",
            };
            // A file using another definition of the name is listed under that one.
            let users: HashSet<&str> = sections
                .iter()
                .flat_map(|s| s.users.iter().map(|(p, _)| p.as_str()))
                .collect();
            let (named_in, skipped) =
                by_text(&files, checkout, repo, contents, name, (&defined, &users))?;
            let s_of = |n: usize| if n == 1 { "" } else { "s" };
            // The list goes once, on the first section without users, the others pointing up.
            let mut at = None;
            for (i, s) in sections.iter_mut().enumerate() {
                if s.verb != "uses" || !s.users.is_empty() {
                    continue;
                }
                let before = s.count.len();
                let none = s.count.replacen("nothing uses it", "no resolved uses", 1);
                s.count = match (named_in.len(), skipped, at) {
                    (0, 0, _) => format!("{}; no file mentions the name {outside}", s.count),
                    (0, k, _) => format!(
                        "{}; no searched file mentions the name {outside} ({k} file{} not searched: excluded by the profile, binary, over 4 MB or unreadable)",
                        s.count,
                        s_of(k)
                    ),
                    (_, _, Some(_)) => format!("{none}; by text: see above"),
                    (n, k, None) => {
                        at = Some(i);
                        let not = match k {
                            0 => String::new(),
                            k => format!("; {k} file{} not searched", s_of(k)),
                        };
                        format!(
                            "{none}; the name appears {outside} in {n} file{} (by text, not resolved{not}):",
                            s_of(n)
                        )
                    }
                };
                extra += s.count.len().saturating_sub(before);
            }
            mentions = at.map(|i| (i, named_in));
        }
    }

    // Fixed lines are always kept; importer and user lists share what the budget leaves.
    let mut run_tests: Vec<&str> = Vec::new();
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    // The part whose count line gets the by-text list.
    let mut list_part = None;
    for (i, s) in sections.iter().enumerate() {
        if mentions.as_ref().is_some_and(|m| m.0 == i) {
            list_part = Some(parts.len());
        }
        for (p, _) in &s.tests {
            if !run_tests.contains(&p.as_str()) {
                run_tests.push(p);
            }
        }
        let fixed = [s.head.clone(), s.count.clone()];
        parts.push((fixed.join("\n"), s.list.clone()));
        let mut after = Vec::new();
        if s.tests.is_empty() {
            match repo.module_of(&s.path) {
                Some(m) => {
                    let n = files
                        .iter()
                        .filter(|f| {
                            f.kind == "test"
                                && repo.module_of(&f.path).is_some_and(|o| o.name == m.name)
                        })
                        .count();
                    after.push(format!(
                        "no test {1} it; module {0} has {n} test files (pack {0})",
                        m.name, s.verb
                    ));
                }
                None if !s.nothing => after.push(format!("no test {} it", s.verb)),
                None => {}
            }
        } else {
            after.extend(tests_block(&s.tests));
        }
        if !after.is_empty() {
            parts.push((after.join("\n"), Vec::new()));
        }
    }
    let filter_of = |p: &str| module_filter(p, &files, graph, sg.as_deref());
    let last = run_line(checkout, repo, &run_tests, &files, &filter_of).unwrap_or_default();

    let fixed_bytes: usize = std::iter::once(&first)
        .chain(parts.iter().map(|(f, _)| f))
        .chain(std::iter::once(&last))
        .filter(|s| !s.is_empty())
        .map(|s| s.len() + 1)
        .sum();
    // The users' lists get the room they would get without the by-text clauses; the by-text
    // list gets what they leave, at most a quarter of the budget (decision 0083).
    let mut room = (budget * 4).saturating_sub(fixed_bytes - extra);
    let mut out: Vec<String> = Vec::new();
    if !first.is_empty() {
        out.push(first);
    }
    let mut list_out = None;
    for (k, (fixed, list)) in parts.into_iter().enumerate() {
        if list_part == Some(k) {
            list_out = Some(out.len());
        }
        out.push(fixed);
        push_cut(&mut out, &list, &mut room);
    }
    if let (Some(o), Some((_, named_in))) = (list_out, &mentions) {
        out[o].push_str(&text_list(named_in, budget.min(room)));
    }
    if !last.is_empty() {
        out.push(last);
    }
    Ok(out.join("\n"))
}

/// The view's file at `path`; `files` are in path order.
fn file_in<'f>(files: &'f [File], path: &str) -> Option<&'f File> {
    files
        .binary_search_by(|f| f.path.as_str().cmp(path))
        .ok()
        .map(|i| &files[i])
}

/// Whether the view's file at `path` is a test; `files` are in path order.
fn is_test_in(files: &[File], path: &str) -> bool {
    file_in(files, path).is_some_and(|f| f.kind == "test")
}

/// Whether files of `path`'s language may hold test code although they are no test files.
fn test_code_language(path: &str) -> bool {
    crate::imports::of(path).is_some_and(Imports::has_test_code)
}

/// Whether the symbol graph `sg` has all of the file at `path` as test code (a Rust module
/// declared under `#[cfg(test)]`: fifth audit U3).
fn test_file_in(sg: Option<&SymbolGraph>, path: &str) -> bool {
    sg.is_some_and(|g| g.file_of(path).is_some_and(|i| g.is_test_file(i)))
}

/// Whether the symbol graph `sg` has some test code in the file at `path`, which is not all
/// test code (Rust's inline `#[cfg(test)] mod tests`).
fn inline_in(sg: Option<&SymbolGraph>, path: &str) -> bool {
    sg.is_some_and(|g| g.file_of(path).is_some_and(|i| g.has_test_code(i)))
}

/// Whether the symbol graph `sg` has tests in the file at `path`, test file or not (`#[test]`
/// functions, `#[cfg(test)]` items).
fn holds_in(sg: Option<&SymbolGraph>, path: &str) -> bool {
    sg.is_some_and(|g| g.file_of(path).is_some_and(|i| g.holds_tests(i)))
}

/// Whether a test file is one to run: a Rust file under its package's `tests/` folder only when
/// it is a test target (`cargo_target`) or a module in a test target's folder (`test_module`);
/// any other there (`tests/common/mod.rs`, `tests/common/helpers.rs`) is a module of the
/// integration tests that declare it (fifth audit U10, V2). `files` are in path order.
fn runnable(path: &str, files: &[File]) -> bool {
    crate::imports::of(path) != Some(Imports::Rust)
        || package_tests(path, files)
            .is_none_or(|rest| cargo_target(rest).is_some() || test_module(path, files).is_some())
}

/// Whether a test file is one to name among the tests to run: `runnable`, and a module of a
/// test target only when it holds tests of its own (the symbol graph `sg`); a module without
/// (shared helpers) is left to the target's root, which declares it and runs every test that
/// uses it.
fn to_name(path: &str, files: &[File], sg: Option<&SymbolGraph>) -> bool {
    runnable(path, files) && (test_module(path, files).is_none() || holds_in(sg, path))
}

/// The root of a Rust test target, its package's `tests/<name>.rs` or `tests/<name>/main.rs`.
fn is_target_root(path: &str, files: &[File]) -> bool {
    crate::imports::of(path) == Some(Imports::Rust)
        && package_tests(path, files).and_then(cargo_target).is_some()
}

/// A module of a Rust test target that is not its root: a file in the target's folder of its
/// package's `tests/` (`tests/<name>/…`, beside the target's root `tests/<name>/main.rs` or
/// `tests/<name>.rs`), by its path alone.
struct TestModule<'p, 'f> {
    /// The target's root.
    root: &'f str,
    /// The target's name, for `cargo test --test <name>`.
    target: &'p str,
}

/// The `TestModule` the Rust file at `path` is, if any (decision 0071, 2026-12-05). `files`
/// are in path order.
fn test_module<'p, 'f>(path: &'p str, files: &'f [File]) -> Option<TestModule<'p, 'f>> {
    let rest = package_tests(path, files)?;
    let (target, inner) = rest.split_once('/')?;
    if !inner.ends_with(".rs") || inner == "main.rs" {
        return None;
    }
    let tests = &path[..path.len() - rest.len()];
    let root = [
        format!("{tests}{target}/main.rs"),
        format!("{tests}{target}.rs"),
    ]
    .iter()
    .find_map(|p| file_in(files, p))?;
    Some(TestModule {
        root: &root.path,
        target,
    })
}

/// The module path of the test target's module at `path` as a test name filter, and the files
/// declaring it on the way from the root, the root first, when they are known for sure (audit
/// 42): the root is `tests/<name>/main.rs` and each module on the way declares the next (an
/// import naming its file whole, `mod store;`), so `tests/it/store/mod.rs` is `store::` and
/// `tests/it/deep/more.rs` `deep::more::`. A module of a `tests/<name>.rs` root (declared
/// through `#[path]`, which the resolver does not read and whose module path the folders do not
/// give) and a file no declaration reaches (a fixture) have none: their target runs whole.
fn declared<'f>(path: &str, files: &'f [File], graph: &Graph) -> Option<(String, Vec<&'f str>)> {
    let root = test_module(path, files)?.root;
    let base = root.strip_suffix("main.rs")?;
    let inner = path.strip_prefix(base)?.strip_suffix(".rs")?;
    let module = inner.strip_suffix("/mod").unwrap_or(inner);
    if module == "mod" {
        return None;
    }
    let segs: Vec<&str> = module.split('/').collect();
    let mut chain = vec![root];
    for i in 0..segs.len() {
        let next = if i + 1 == segs.len() {
            file_in(files, path)?
        } else {
            let name = segs[..=i].join("/");
            [format!("{base}{name}.rs"), format!("{base}{name}/mod.rs")]
                .iter()
                .find_map(|p| file_in(files, p))?
        };
        if !graph.declares(chain[chain.len() - 1], &next.path) {
            return None;
        }
        chain.push(&next.path);
    }
    chain.pop();
    Some((format!("{}::", segs.join("::")), chain))
}

/// The filter to run the test target's module at `path` by (`declared`), when it holds tests
/// of its own; else none, and its target runs whole.
fn module_filter(
    path: &str,
    files: &[File],
    graph: &Graph,
    sg: Option<&SymbolGraph>,
) -> Option<String> {
    if !holds_in(sg, path) {
        return None;
    }
    declared(path, files, graph).map(|(filter, _)| filter)
}

/// Whether a test target's root only declares modules: no item of its own (the symbol graph
/// `sg`) and no import of another file that does not name it whole (`pub use store::fixture`).
/// A module's import of such a root (`use crate::common;`, a `#[path]` module the resolver
/// takes for the root) reaches only modules the root declares, which are the module's own
/// imports; a module's import of any other root may be of its items (audit 42).
fn only_declares(root: &str, graph: &Graph, sg: Option<&SymbolGraph>) -> bool {
    !graph.imports_items(root)
        && sg.is_some_and(|g| {
            g.file_of(root)
                .is_some_and(|i| g.files()[i].symbols().all(|s| s.kind == "module"))
        })
}

/// For a file under a package's own `tests/` folder (`<package>/tests/…`, a folder whose
/// `Cargo.toml` is among `files`, in path order), its path after `tests/`. A `tests` folder
/// under `src/` holds unit-test modules, not integration tests (fifth audit V1).
fn package_tests<'p>(path: &'p str, files: &[File]) -> Option<&'p str> {
    path.rmatch_indices("tests/")
        .filter(|&(i, _)| i == 0 || path.as_bytes()[i - 1] == b'/')
        .find(|&(i, _)| file_in(files, &format!("{}Cargo.toml", &path[..i])).is_some())
        .map(|(i, m)| &path[i + m.len()..])
}

/// The Cargo test target of a path after a package's `tests/`: `<name>.rs` and
/// `<name>/main.rs` are the target `<name>`; nothing else there is one.
fn cargo_target(rest: &str) -> Option<&str> {
    match rest.split_once('/') {
        None => rest.strip_suffix(".rs"),
        Some((dir, "main.rs")) => Some(dir),
        Some(_) => None,
    }
}

/// How `impact` tells test code: whether a file is all test code, whether a file that is not
/// holds some (inline tests), and the symbol graph when it was built, which tells whether a
/// file holds tests of its own, test file or not, and what a test target's root defines.
type TestCode<'a> = (
    &'a dyn Fn(&str) -> bool,
    &'a dyn Fn(&str) -> bool,
    Option<&'a SymbolGraph>,
);

/// A file's head line: its path, with its module when it has one.
fn file_head(repo: &Repo, path: &str) -> String {
    match repo.module_of(path) {
        Some(m) => format!("{path}  (module {})", m.name),
        None => path.to_string(),
    }
}

/// A symbol's lines of `text`, 1-based and inclusive.
fn lines_of(text: &str, start: usize, end: usize) -> impl Iterator<Item = &str> {
    text.lines()
        .skip(start.saturating_sub(1))
        .take((end + 1).saturating_sub(start))
}

/// `Class.name` for a method, else the name.
pub(crate) fn label(name: &str, parent: Option<&str>) -> String {
    match parent {
        Some(p) => format!("{p}.{name}"),
        None => name.to_string(),
    }
}

/// The tests block: `tests to run (N):`, the first `MAX_TESTS` as `  path  why`, then
/// `  … N more` for the rest.
fn tests_block<S: AsRef<str>>(tests: &[(S, &str)]) -> Vec<String> {
    let mut out = vec![format!("tests to run ({}):", tests.len())];
    for (p, why) in tests.iter().take(MAX_TESTS) {
        out.push(format!("  {}  {why}", p.as_ref()));
    }
    if tests.len() > MAX_TESTS {
        out.push(format!("  … {} more", tests.len() - MAX_TESTS));
    }
    out
}

/// The filter a module of a test target is run by, if any (`module_filter`); none runs its
/// target whole.
type ModuleFilter<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The `run:` line of `impact`: `run_lines` with the profile's test command; none without a
/// command or without tests. `files` are in path order.
fn run_line(
    checkout: &Checkout,
    repo: &Repo,
    tests: &[&str],
    files: &[File],
    filter_of: ModuleFilter,
) -> Option<String> {
    let lines = runs(checkout, repo, tests, files, MAX_TESTS, filter_of)?.lines();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The `Runs` of `tests` with the profile's test command, at most `max` tests in each command;
/// none without a command or without tests. `files` are in path order.
fn runs(
    checkout: &Checkout,
    repo: &Repo,
    tests: &[&str],
    files: &[File],
    max: usize,
    filter_of: ModuleFilter,
) -> Option<Runs> {
    let cmd = repo.profile.as_ref()?.profile.tests.command.as_deref()?;
    if tests.is_empty() {
        return None;
    }
    let tests: Vec<(&str, Option<Imports>)> =
        tests.iter().map(|&p| (p, crate::imports::of(p))).collect();
    Some(runs_of(checkout, cmd, &tests, files, max, filter_of))
}

/// Whose tests a test file or a test command runs: Cargo's, Python's, PHP's, or any other
/// (TypeScript's and those of languages without imports).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runner {
    Cargo,
    Python,
    Php,
    Other,
}

impl Runner {
    fn of(lang: Option<Imports>) -> Runner {
        match lang {
            Some(Imports::Rust) => Runner::Cargo,
            Some(Imports::Python) => Runner::Python,
            Some(Imports::Php) => Runner::Php,
            Some(Imports::TypeScript) | None => Runner::Other,
        }
    }

    /// The runner of the test command `cmd`, by its program and words.
    fn of_command(cmd: &str) -> Runner {
        if program(cmd) == "cargo" {
            Runner::Cargo
        } else if python_command(cmd) {
            Runner::Python
        } else if php_runner(cmd) {
            Runner::Php
        } else {
            Runner::Other
        }
    }
}

/// The lines that run `tests` (test files, or for a module's pack the folders of its tests
/// that are not Rust's, each with the language of its tests) with the test command `cmd`, by
/// one rule for every language (sixth audit P7, H2): a test goes into `cmd` (`{files}` replaced
/// by the first `MAX_TESTS`) only when it is of the command's runner (`Runner::of_command`:
/// Cargo, a Python command, a PHP runner, else any other command, which takes TypeScript's and
/// the tests of languages without imports); the others get a line of their own per runner,
/// after it, in the order Rust, Python, PHP, other. A Rust test file goes into a Cargo command
/// only when it runs every test (no `{files}`, which Cargo would take for a test name filter);
/// else the Rust tests that are test targets or modules (`runnable`) are named as the `cargo
/// test` each needs (fifth audit R2, V8). With none of its own tests, a command is still shown
/// when it has no `{files}` and is of no language's runner (`just test`, `make test`), since it
/// may well run the others (fifth audit V7). A Python test goes to pytest as its target
/// (`pytest_target`: a `conftest.py` as its folder), to Django's `manage.py test` as a dotted
/// label; PHP's own line names Pest when the repo has it (`has_pest`), else PHPUnit. `files` are
/// in path order. Shared by `impact` and `pack`.
pub(crate) fn run_lines(
    checkout: &Checkout,
    cmd: &str,
    tests: &[(&str, Option<Imports>)],
    files: &[File],
) -> Vec<String> {
    // A pack knows no module's path: each test target with modules among them runs whole.
    runs_of(checkout, cmd, tests, files, MAX_TESTS, &|_| None).lines()
}

/// What `run_lines` says, before it is written as lines (tenth audit I4): the test command
/// with its tests, the Rust tests' `cargo test` commands, the pytest and PHP commands with
/// theirs, and the files of the other tests, which have no command. Each command is a template
/// whose `{files}` takes its tests joined by spaces.
struct Runs {
    own: Option<(String, Vec<String>)>,
    rust: Vec<String>,
    python: Option<(String, Vec<String>)>,
    php: Option<(String, Vec<String>)>,
    other: Vec<String>,
}

/// The longest command `Runs::commands` makes from a list of tests, in characters, on every OS:
/// under the 8,191 of a Windows command line run through cmd.exe, as `.cmd` shims (`pnpm`,
/// `npx`) are (second look K1).
const MAX_COMMAND: usize = 8_000;

impl Runs {
    /// The lines of `run_lines`: each command with all its tests.
    fn lines(self) -> Vec<String> {
        let whole = |(cmd, list): (String, Vec<String>)| cmd.replace("{files}", &list.join(" "));
        let mut out: Vec<String> = self
            .own
            .map(|c| format!("run: {}", whole(c)))
            .into_iter()
            .collect();
        if !self.rust.is_empty() {
            out.push(format!("run the Rust tests: {}", self.rust.join("; ")));
        }
        out.extend(
            self.python
                .map(|c| format!("run the Python tests: {}", whole(c))),
        );
        out.extend(self.php.map(|c| format!("run the PHP tests: {}", whole(c))));
        if !self.other.is_empty() {
            out.push(format!(
                "run the other tests with their own runner: {}",
                self.other.join(" ")
            ));
        }
        out
    }

    /// The commands, for `impact --changed --json`: the test command's, then each Cargo,
    /// pytest and PHP command; the other tests' files are no command and give none. A command
    /// whose tests make it longer than `MAX_COMMAND` is split into several, in order, each as
    /// long as fits (a test too long for any is a command alone).
    fn commands(self) -> Vec<String> {
        let mut out: Vec<String> = self.own.map(split).unwrap_or_default();
        out.extend(self.rust);
        out.extend(self.python.map(split).unwrap_or_default());
        out.extend(self.php.map(split).unwrap_or_default());
        out
    }
}

/// The command `cmd` with its `{files}` replaced by `list`, split into as few commands of at
/// most `MAX_COMMAND` characters as the order allows; one command when `cmd` has no `{files}`.
fn split((cmd, list): (String, Vec<String>)) -> Vec<String> {
    let make = |chunk: &[String]| cmd.replace("{files}", &chunk.join(" "));
    if !cmd.contains("{files}") {
        return vec![make(&list)];
    }
    let mut out = Vec::new();
    let mut start = 0;
    for end in 1..=list.len() {
        if end - start > 1 && make(&list[start..end]).chars().count() > MAX_COMMAND {
            out.push(make(&list[start..end - 1]));
            start = end - 1;
        }
    }
    out.push(make(&list[start..]));
    out
}

/// `run_lines`' rule, each command naming at most `max` tests, but for the test targets with
/// modules among the Rust tests, each one command over all of them; `filter_of` gives the
/// filter of each module.
fn runs_of(
    checkout: &Checkout,
    cmd: &str,
    tests: &[(&str, Option<Imports>)],
    files: &[File],
    max: usize,
    filter_of: ModuleFilter,
) -> Runs {
    let runner = Runner::of_command(cmd);
    let whole = !cmd.contains("{files}");
    let django = manage_py_folder(cmd);
    // The command's own tests, then the others by runner.
    let mut own: Vec<String> = Vec::new();
    let mut rust: Vec<&str> = Vec::new();
    let (mut py, mut php, mut other): (Vec<String>, Vec<String>, Vec<String>) = Default::default();
    for &(p, lang) in tests {
        match Runner::of(lang) {
            Runner::Cargo if runner == Runner::Cargo && whole => push_new(&mut own, p.into()),
            Runner::Cargo => rust.push(p),
            Runner::Python if runner == Runner::Python => {
                let target = pytest_target(p);
                let target = match &django {
                    Some(base) => django_label(&target, base),
                    None => target,
                };
                push_new(&mut own, target);
            }
            Runner::Python => push_new(&mut py, pytest_target(p)),
            Runner::Php if runner == Runner::Php => push_new(&mut own, p.into()),
            Runner::Php => push_new(&mut php, p.into()),
            Runner::Other if runner == Runner::Other => push_new(&mut own, p.into()),
            Runner::Other => push_new(&mut other, p.into()),
        }
    }
    let first = |mut list: Vec<String>| -> Vec<String> {
        list.truncate(max);
        list
    };
    let own = (!own.is_empty() || (whole && runner == Runner::Other))
        .then(|| (cmd.to_string(), first(own)));
    let commands = cargo_commands(&rust, files, max, filter_of);
    let php_program = || {
        if has_pest(checkout, files) {
            "vendor/bin/pest"
        } else {
            "vendor/bin/phpunit"
        }
    };
    Runs {
        own,
        rust: commands,
        python: (!py.is_empty()).then(|| ("pytest {files}".to_string(), first(py))),
        php: (!php.is_empty()).then(|| (format!("{} {{files}}", php_program()), first(php))),
        other: first(other),
    }
}

/// The `cargo test` commands of the Rust tests `rust`, in the order of their first test (audit
/// 42: a run line never runs fewer tests than the change can affect).
/// - A test target with a module among them (`test_module`) is one command over all of them,
///   whatever `max`: with each module's filter (`filter_of`), several after `--` (`cargo test
///   --test it -- locate:: docs::`, which libtest takes as tests matching any of them; split past
///   `MAX_COMMAND`); whole (`cargo test --test it`) when its root is among them or a module has
///   no filter (no tests of its own, or a module path not known for sure). A filter another of
///   the target holds adds nothing (`store::deep::` beside `store::`).
/// - The other tests, at most `max`: each `cargo_test`'s command once, a `src/` filter another
///   one holds left out (`store::tests::deeper::` beside `store::tests::`).
fn cargo_commands(
    rust: &[&str],
    files: &[File],
    max: usize,
    filter_of: ModuleFilter,
) -> Vec<String> {
    enum Cmd {
        Target(usize),
        Plain(String),
    }
    let rust: Vec<&str> = rust
        .iter()
        .copied()
        .filter(|p| runnable(p, files))
        .collect();
    // The roots of the targets with modules among the tests, with their names.
    let mut roots: HashMap<&str, &str> = HashMap::new();
    for p in &rust {
        if let Some(m) = test_module(p, files) {
            roots.insert(m.root, m.target);
        }
    }
    // Per target with modules: its name, whether it runs whole, its modules' filters.
    let mut targets: Vec<(&str, bool, Vec<String>)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut order: Vec<Cmd> = Vec::new();
    let mut plain = 0;
    for &p in &rust {
        let (root, name, filter) = match test_module(p, files) {
            Some(m) => (m.root, m.target, filter_of(p)),
            None => match roots.get_key_value(p) {
                Some((&root, &name)) => (root, name, None),
                None => {
                    if plain < max {
                        plain += 1;
                        let c = cargo_test(p, files);
                        if !order.iter().any(|o| matches!(o, Cmd::Plain(x) if *x == c)) {
                            order.push(Cmd::Plain(c));
                        }
                    }
                    continue;
                }
            },
        };
        let i = *at.entry(root).or_insert_with(|| {
            targets.push((name, false, Vec::new()));
            order.push(Cmd::Target(targets.len() - 1));
            targets.len() - 1
        });
        match filter {
            Some(f) => push_new(&mut targets[i].2, f),
            None => targets[i].1 = true,
        }
    }
    let filters: Vec<&str> = order
        .iter()
        .filter_map(|c| match c {
            Cmd::Plain(c) => c.strip_prefix("cargo test ").filter(|f| f.ends_with("::")),
            Cmd::Target(_) => None,
        })
        .collect();
    let holds = |list: &[&str], f: &str| list.iter().any(|o| f.len() > o.len() && f.starts_with(o));
    let mut out = Vec::new();
    for c in &order {
        match c {
            Cmd::Plain(c) => {
                if !c
                    .strip_prefix("cargo test ")
                    .is_some_and(|f| holds(&filters, f))
                {
                    out.push(c.clone());
                }
            }
            Cmd::Target(i) => {
                let (name, whole, list) = &targets[*i];
                let head = format!("cargo test --test {name}");
                let mine: Vec<&str> = list.iter().map(String::as_str).collect();
                let list: Vec<String> = list.iter().filter(|f| !holds(&mine, f)).cloned().collect();
                match list.as_slice() {
                    _ if *whole => out.push(head),
                    [f] => out.push(format!("{head} {f}")),
                    _ => out.extend(split((format!("{head} -- {{files}}"), list))),
                }
            }
        }
    }
    out
}

/// Pushes `item` unless `list` holds it.
fn push_new(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// The repo folder of the `manage.py` a test command runs, after the `cd <dir>` words before it
/// (`cd backend && python manage.py test`: `backend`, sixth audit X9); `None` without one. A `cd`
/// to an absolute path is not followed.
fn manage_py_folder(cmd: &str) -> Option<String> {
    let mut cwd = String::new();
    let mut buf = String::new();
    let mut words = cmd.split_whitespace();
    while let Some(w) = words.next() {
        if w == "cd" {
            if let Some(d) = words.next().filter(|d| !d.starts_with(['/', '\\', '~']))
                && normalize_into(&cwd, d, &mut buf).is_some()
            {
                cwd = buf.clone();
            }
        } else if w.rsplit(['/', '\\']).next() == Some("manage.py") {
            return normalize_into(&cwd, dir_of(w), &mut buf).map(|()| buf);
        }
    }
    None
}

/// Django's dotted test label for the pytest target `target` (a file or a folder), relative to
/// `base`, the folder of the `manage.py` the command runs (`polls/tests.py`: `polls.tests`).
fn django_label(target: &str, base: &str) -> String {
    let rel = match base {
        "" => target,
        b => target
            .strip_prefix(b)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(target),
    };
    if rel == "." {
        return rel.to_string();
    }
    rel.strip_suffix(".py").unwrap_or(rel).replace('/', ".")
}

/// The words of a test command after its leading environment assignments (`X=y cmd`).
fn words(cmd: &str) -> impl Iterator<Item = &str> {
    cmd.split_whitespace().skip_while(|w| {
        w.split_once('=')
            .is_some_and(|(k, _)| !k.is_empty() && !k.contains('/'))
    })
}

/// The file name of a word, lowercase, without `.bat`, `.phar` or `.exe`.
fn stem(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    [".bat", ".phar", ".exe"]
        .iter()
        .find_map(|e| name.strip_suffix(e))
        .map_or(name.clone(), str::to_string)
}

/// The program of a test command (after its environment assignments), as written.
fn program(cmd: &str) -> &str {
    words(cmd).next().unwrap_or("")
}

/// Whether the repo has Pest: `vendor/bin/pest`, or `pestphp/pest` in a `composer.json` outside
/// `vendor/`. `files` are in path order.
fn has_pest(checkout: &Checkout, files: &[File]) -> bool {
    let vendored = |p: &str| p.starts_with("vendor/") || p.contains("/vendor/");
    if files
        .iter()
        .any(|f| f.path == "vendor/bin/pest" || f.path.ends_with("/vendor/bin/pest"))
    {
        return true;
    }
    let manifests: Vec<&File> = files
        .iter()
        .filter(|f| f.path == "composer.json" || f.path.ends_with("/composer.json"))
        .filter(|f| !vendored(&f.path))
        .collect();
    if manifests.is_empty() {
        return false;
    }
    let Ok(shared) = SharedReader::open(checkout) else {
        return false;
    };
    let reader = shared.reader();
    manifests.iter().any(|f| {
        file_text(&reader, f)
            .ok()
            .flatten()
            .is_some_and(|t| t.contains("\"pestphp/pest\""))
    })
}

/// What pytest is given for the Python test file `path`: the file, or for a `conftest.py`,
/// which holds no tests of its own, its folder (`.` at the root).
fn pytest_target(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, "conftest.py")) => dir.to_string(),
        None if path == "conftest.py" => ".".to_string(),
        _ => path.to_string(),
    }
}

/// Whether the test command runs PHP tests: its program (after environment assignments) is
/// PHPUnit, Pest, ParaTest, `php`, Composer (`composer test`) or Laravel Sail (`sail test`), or
/// one of its words is PHPUnit, Pest, ParaTest or `artisan` (`docker compose exec app php
/// artisan test`), by file name (sixth audit H6).
fn php_runner(cmd: &str) -> bool {
    matches!(
        stem(program(cmd)).as_str(),
        "phpunit" | "pest" | "paratest" | "php" | "composer" | "sail"
    ) || words(cmd).any(|w| {
        matches!(
            stem(w).as_str(),
            "phpunit" | "pest" | "paratest" | "artisan"
        )
    })
}

/// Whether a test command runs Python's tests: it calls `pytest` (`uv run pytest`,
/// `python -m pytest`) or Django's `manage.py`, or its program is a Python interpreter.
fn python_command(cmd: &str) -> bool {
    stem(program(cmd)).starts_with("python")
        || words(cmd).any(|w| matches!(stem(w).as_str(), "pytest" | "py.test" | "manage.py"))
}

/// The `cargo test` that runs the tests of the Rust file `path`: `--test <name>` for an
/// integration test (its package's `tests/<name>.rs` or `tests/<name>/main.rs`), else a filter
/// by its module path under `src/` (`src/store/mod.rs`: `store::`; `src/store/tests/mod.rs`:
/// `store::tests::`), else every test. A module of a test target is `cargo_commands`'. `files`
/// are in path order.
fn cargo_test(path: &str, files: &[File]) -> String {
    if let Some(name) = package_tests(path, files).and_then(cargo_target) {
        return format!("cargo test --test {name}");
    }
    let segs: Vec<&str> = path.split('/').collect();
    if let Some(at) = segs.iter().rposition(|s| *s == "src") {
        let mut module: Vec<&str> = segs[at + 1..].to_vec();
        if let Some(last) = module.pop() {
            match last.trim_end_matches(".rs") {
                "mod" | "lib" | "main" => {}
                stem => module.push(stem),
            }
        }
        if !module.is_empty() && module[0] != "bin" {
            return format!("cargo test {}::", module.join("::"));
        }
    }
    "cargo test".to_string()
}

/// The bytes of `  … N more` and its newline; none for nothing left out.
fn marker(n: usize) -> usize {
    if n == 0 {
        0
    } else {
        format!("  … {n} more").len() + 1
    }
}

/// Pushes the lines of `list`, indented two spaces, while each fits in `room` with the marker
/// for those after it kept back, then `  … N more` for the rest; what it pushes comes off
/// `room`.
fn push_cut(out: &mut Vec<String>, list: &[String], room: &mut usize) {
    let mut shown = 0;
    for line in list {
        let line = format!("  {line}");
        if line.len() + 1 + marker(list.len() - shown - 1) > *room {
            break;
        }
        *room -= line.len() + 1;
        out.push(line);
        shown += 1;
    }
    if shown < list.len() {
        *room = room.saturating_sub(marker(list.len() - shown));
        out.push(format!("  … {} more", list.len() - shown));
    }
}

/// Whether `text` holds `name` with no identifier character touching it.
fn mentions(text: &str, name: &str) -> bool {
    let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
    text.match_indices(name).any(|(i, _)| {
        !ident(text[..i].chars().next_back()) && !ident(text[i + name.len()..].chars().next())
    })
}

/// The test files named after `path` by its language's convention, by path. `files` are in
/// path order. TypeScript (and a file of no language with imports): beside it, whose name
/// starts with its name minus the last extension and a `.`. Rust: its package's integration
/// test of the same name (fifth audit R6). Python: pytest's `test_<stem>.py` and
/// `<stem>_test.py`, beside it or in a `tests/` folder.
fn same_name_tests<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    match crate::imports::of(path) {
        Some(Imports::Rust) => rust_same_name_tests(path, files),
        Some(Imports::Python) => python_same_name_tests(path, files),
        Some(Imports::Php) => php_same_name_tests(path, files),
        Some(Imports::TypeScript) | None => beside_by_name(path, files),
    }
}

/// For a Python file `<dir>/<stem>.py` (a package's `__init__.py`: the package's name), the
/// test files `test_<stem>.py` and `<stem>_test.py` beside it, or in a `tests` or `test` folder
/// of any folder above it, directly or under the end of the path from there to the file, or
/// one suite folder (`is_suite`) deeper (`src/shop/money.py` has `tests/test_money.py`,
/// `tests/shop/test_money.py` and `tests/unit/test_money.py`: sixth audit P8; not
/// `tests/orders/test_money.py`: X4), by path.
fn python_same_name_tests<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let Some(stem) = name
        .strip_suffix(".py")
        .or_else(|| name.strip_suffix(".pyi"))
    else {
        return Vec::new();
    };
    let stem = match stem {
        "__init__" => dir.rsplit('/').next().unwrap_or(""),
        s => s,
    };
    if stem.is_empty() {
        return Vec::new();
    }
    let names = [format!("test_{stem}.py"), format!("{stem}_test.py")];
    let segs: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let mut out: Vec<&str> = names
        .iter()
        .filter_map(|n| file_in(files, &under(dir, n)))
        .filter(|f| f.kind == "test" && f.path != path)
        .map(|f| f.path.as_str())
        .collect();
    // Each folder above the file (`segs[..a]`): the test files in its `tests` or `test` folder
    // whose folders below it are an end of the rest of the path, with or without a suite folder
    // first.
    for a in 0..=segs.len() {
        for t in ["tests", "test"] {
            let folder = format!("{}/", under(&segs[..a].join("/"), t));
            let first = files.partition_point(|f| f.path.as_str() < folder.as_str());
            for f in files[first..]
                .iter()
                .take_while(|f| f.path.starts_with(&folder))
            {
                let rest = &f.path[folder.len()..];
                let (between, name) = rest.rsplit_once('/').unwrap_or(("", rest));
                if f.kind != "test" || !names.iter().any(|n| n == name) {
                    continue;
                }
                let between: Vec<&str> = between.split('/').filter(|s| !s.is_empty()).collect();
                let tail = &segs[a..];
                // A folder mirroring another package is no suite folder (sixth audit X4).
                let suite = between.first().is_some_and(|s| is_suite(s));
                if tail.ends_with(&between) || (suite && tail.ends_with(&between[1..])) {
                    out.push(&f.path);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// For a Rust file under a package's `src/`, the package's `tests/<stem>.rs`,
/// `tests/<stem>/main.rs` and the modules `tests/<target>/<stem>.rs` of its test targets
/// (`src/cli.rs` has `tests/cli.rs`, or `tests/it/cli.rs` in a target `it`; `src/store/mod.rs`
/// has `tests/store.rs`); none for a crate root.
fn rust_same_name_tests<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    let (package, rest) = match path.rfind("/src/") {
        Some(i) => (&path[..=i], &path[i + 5..]),
        None => match path.strip_prefix("src/") {
            Some(rest) => ("", rest),
            None => return Vec::new(),
        },
    };
    let (dir, name) = rest.rsplit_once('/').unwrap_or(("", rest));
    let stem = match name.strip_suffix(".rs") {
        Some("mod") => dir.rsplit('/').next().unwrap_or(""),
        Some("lib" | "main") if dir.is_empty() => return Vec::new(),
        Some(stem) => stem,
        None => return Vec::new(),
    };
    if stem.is_empty() {
        return Vec::new();
    }
    let tests = format!("{package}tests/");
    let first = files.partition_point(|f| f.path.as_str() < tests.as_str());
    let module = format!("/{stem}.rs");
    // A module of the same name in a test target's folder (`tests/it/cli.rs`, decision 0071).
    let modules = files[first..]
        .iter()
        .take_while(|f| f.path.starts_with(&tests))
        .filter(|f| {
            let rest = &f.path[tests.len()..];
            rest.ends_with(&module) && rest.matches('/').count() == 1
        })
        .filter(|f| test_module(&f.path, files).is_some());
    [
        format!("{tests}{stem}.rs"),
        format!("{tests}{stem}/main.rs"),
    ]
    .iter()
    .filter_map(|p| file_in(files, p))
    .chain(modules)
    .filter(|f| f.kind == "test")
    .map(|f| f.path.as_str())
    .collect()
}

/// For a PHP file `<stem>.php`, the PHPUnit tests `<stem>Test.php` beside it and under the
/// `tests/` (or `Tests/`) folder of its package, at the same path below it as the file is below
/// its last `src/`, `app/` or `lib/` folder, or one suite folder (`is_suite`) deeper
/// (`tests/Unit/…`), or directly in the tests folder or a suite folder (Laravel's flat
/// `tests/Feature/<stem>Test.php`); and under the `Tests/` folder of any folder above it, at
/// the path from there (a Symfony bundle's `Tests/Controller/<stem>Test.php`: sixth audit H4).
/// `src/Foo/Bar.php` has `tests/Foo/BarTest.php`, `tests/Unit/Foo/BarTest.php`,
/// `tests/Unit/BarTest.php` and `tests/BarTest.php`, not `tests/Baz/BarTest.php` (X4).
fn php_same_name_tests<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let Some(stem) = name.strip_suffix(".php") else {
        return Vec::new();
    };
    let test = format!("{stem}Test.php");
    let segs: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    let (package, rel) = match segs
        .iter()
        .rposition(|s| matches!(*s, "src" | "app" | "lib"))
    {
        Some(at) => (&segs[..at], &segs[at + 1..]),
        None => (&segs[..0], &segs[..]),
    };
    let mut out: Vec<&str> = Vec::new();
    if let Some(f) = file_in(files, &under(dir, &test)).filter(|f| f.kind == "test") {
        out.push(&f.path);
    }
    // The test files under the folder `tests` whose path below it is `tail`, with or without a
    // suite folder first, or the test file alone in a suite folder.
    let mut scan = |tests: String, tail: String| {
        let first = files.partition_point(|f| f.path.as_str() < tests.as_str());
        for f in files[first..]
            .iter()
            .take_while(|f| f.path.starts_with(&tests))
        {
            let rest = &f.path[tests.len()..];
            // A suite folder (`Unit/`, `Feature/`), not one mirroring another namespace
            // (sixth audit X4).
            let suite = |s: &str| {
                s.strip_suffix('/')
                    .is_some_and(|s| !s.contains('/') && is_suite(s))
            };
            let found = rest
                .strip_suffix(&tail)
                .is_some_and(|s| s.is_empty() || suite(s))
                || rest
                    .strip_suffix(&test)
                    .is_some_and(|s| s.is_empty() || suite(s));
            if found && f.kind == "test" {
                out.push(&f.path);
            }
        }
    };
    let tail = |segs: &[&str]| {
        segs.iter()
            .copied()
            .chain(std::iter::once(test.as_str()))
            .collect::<Vec<_>>()
            .join("/")
    };
    for folder in ["tests", "Tests"] {
        let mut wanted = package.to_vec();
        wanted.push(folder);
        scan(format!("{}/", wanted.join("/")), tail(rel));
    }
    for a in 0..segs.len() {
        let mut wanted = segs[..a].to_vec();
        wanted.push("Tests");
        scan(format!("{}/", wanted.join("/")), tail(&segs[a..]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether a folder under `tests/` names a suite (`unit`, `Feature`, ...), any case, rather
/// than a package or namespace the tests mirror.
fn is_suite(folder: &str) -> bool {
    ["unit", "integration", "functional", "feature", "e2e"]
        .iter()
        .any(|s| folder.eq_ignore_ascii_case(s))
}

/// `dir/name`, or `name` at the root.
fn under(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// Test files beside `path` whose name starts with its name minus the last extension and a
/// `.`, by path. `files` are in path order.
fn beside_by_name<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    // `user.service.ts` has `user.service.spec.ts`, not `user.controller.spec.ts`.
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let start = match dir {
        "" => format!("{stem}."),
        _ => format!("{dir}/{stem}."),
    };
    // The paths that start so are one run of the view.
    let first = files.partition_point(|f| f.path.as_str() < start.as_str());
    files[first..]
        .iter()
        .take_while(|f| f.path.starts_with(&start))
        .filter(|f| !f.path[start.len()..].contains('/') && f.kind == "test" && f.path != path)
        .map(|f| f.path.as_str())
        .collect()
}

/// The tests `impact <path>` names for the file `path` of the view (`files`, in path order), in
/// its order; the symbol graph is looked at as `impact` does, only for a language whose files
/// may hold test code (the board's test badge, decision 0080).
pub(crate) fn file_tests(
    files: &[File],
    graph: &Graph,
    sg: &SymbolGraph,
    path: &str,
) -> Vec<String> {
    let sg = test_code_language(path).then_some(sg);
    let is_test = |p: &str| is_test_in(files, p) || test_file_in(sg, p);
    let inline_of = |p: &str| inline_in(sg, p);
    let direct = graph.importers(path);
    let why = ("", "", "", "");
    tests_of(
        path,
        inline_of(path),
        &direct,
        files,
        graph,
        (&is_test, &inline_of, sg),
        why,
    )
    .into_iter()
    .map(|(p, _)| p)
    .collect()
}

/// `impact <path>`'s `run:` line for `tests`, the tests `file_tests` gives for the file `path`.
pub(crate) fn file_run_line(
    checkout: &Checkout,
    repo: &Repo,
    files: &[File],
    graph: &Graph,
    sg: &SymbolGraph,
    path: &str,
    tests: &[&str],
) -> Option<String> {
    let sg = test_code_language(path).then_some(sg);
    let filter_of = |p: &str| module_filter(p, files, graph, sg);
    run_line(checkout, repo, tests, files, &filter_of)
}

/// The tests of the file `path`, given `direct`, the files that import or use it: the file
/// itself when it holds test code (`inline`, `inline tests`), test files named after it
/// (`same name`), the test files among `direct` (`why.0`), the files among `direct` that hold
/// inline tests (`why.1`), the Rust integration tests named after a Rust file among `direct`
/// (`why.2`), test files importing one of `direct` (`why.3`); in that order, each group by
/// path, without repeats, and without a test file that is not one to name (`to_name`). A test
/// target's root is not named for a module of its own that is named, or that is `path` and
/// holds tests (`its own tests`, named in its place): the module's filter runs those tests
/// without the rest of the target; and a module importing its own root (`crate::common`, a
/// `#[path]` module the resolver does not follow, or an item of the root) does not import an
/// importer through it (decision 0071, 2026-12-05).
fn tests_of(
    path: &str,
    inline: bool,
    direct: &[&str],
    files: &[File],
    graph: &Graph,
    (is_test, inline_of, sg): TestCode,
    why: (&'static str, &'static str, &'static str, &'static str),
) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    if inline {
        out.push((path.to_string(), "inline tests"));
    }
    // A test target's root and a module of one holding tests are tests of their own: the root
    // runs its whole target, the module its filter (audit 42).
    let own = !inline
        && is_test(path)
        && (is_target_root(path, files)
            || (test_module(path, files).is_some() && holds_in(sg, path)));
    if own {
        out.push((path.to_string(), "its own tests"));
    }
    // The files declaring such a module from its root, which reach it by declaring it: none of
    // them is named for it unless it holds tests of its own (a root's `#[test]` calling into the
    // module, a parent's test of its child: audit 42, second look).
    let chain: Vec<&str> = if own {
        declared(path, files, graph).map_or_else(Vec::new, |(_, chain)| chain)
    } else {
        Vec::new()
    };
    let declares_only = |c: &[&str], p: &str| c.contains(&p) && !holds_in(sg, p);
    let mut seen: HashSet<&str> = HashSet::from([path]);
    for p in same_name_tests(path, files) {
        if to_name(p, files, sg) && seen.insert(p) {
            out.push((p.to_string(), "same name"));
        }
    }
    let mut first: Vec<&str> = direct.iter().copied().filter(|p| is_test(p)).collect();
    first.sort_unstable();
    for p in first {
        if !declares_only(&chain, p) && to_name(p, files, sg) && seen.insert(p) {
            out.push((p.to_string(), why.0));
        }
    }
    // An importer's or user's own inline tests (fifth audit R4).
    let mut inline: Vec<&str> = direct.iter().copied().filter(|p| inline_of(p)).collect();
    inline.sort_unstable();
    for p in inline {
        if seen.insert(p) {
            out.push((p.to_string(), why.1));
        }
    }
    // A Rust importer's or user's integration test by name (`tests/cli.rs` for `src/cli.rs`),
    // which runs the code through the binary rather than importing it. Rust's alone: a
    // TypeScript test beside an importer imports it, and its answers stay as they were.
    let named: BTreeSet<&str> = direct
        .iter()
        .filter(|d| crate::imports::of(d) == Some(Imports::Rust))
        .flat_map(|d| same_name_tests(d, files))
        .collect();
    for p in named {
        if to_name(p, files, sg) && seen.insert(p) {
            out.push((p.to_string(), why.2));
        }
    }
    let second: BTreeSet<&str> = direct
        .iter()
        .flat_map(|&d| graph.importers(d).into_iter().map(move |p| (d, p)))
        .filter(|&(d, p)| {
            is_test(p)
                && !(chain.contains(&d) && declares_only(&chain, p))
                && !(seen.contains(d)
                    && declared(d, files, graph).is_some_and(|(_, c)| declares_only(&c, p)))
                && !(test_module(p, files).is_some_and(|t| t.root == d)
                    && only_declares(d, graph, sg))
        })
        .map(|(_, p)| p)
        .collect();
    for p in second {
        if to_name(p, files, sg) && seen.insert(p) {
            out.push((p.to_string(), why.3));
        }
    }
    out
}

/// The importers and tests of one file, given `direct`, the files that import it, and whether
/// it holds test code itself (`inline`).
fn section(
    head: String,
    path: &str,
    direct: Vec<&str>,
    files: &[File],
    graph: &Graph,
    test_code: TestCode,
    inline: bool,
) -> Section {
    let (tests, code): (Vec<&str>, Vec<&str>) = direct.iter().partition(|p| test_code.0(p));
    let out = tests_of(
        path,
        inline,
        &direct,
        files,
        graph,
        test_code,
        (
            "imports it",
            "inline tests of an importer",
            "same name as an importer",
            "imports an importer",
        ),
    );
    let nothing = direct.is_empty() && out.is_empty();
    let count = match direct.len() {
        _ if nothing => format!("nothing imports {path} and no test covers it"),
        0 => "nothing imports it".to_string(),
        n => {
            let mut line = format!("imported by {n} file{}", if n == 1 { "" } else { "s" });
            if !tests.is_empty() {
                line.push_str(&format!(", {} of them tests", tests.len()));
            }
            line + ":"
        }
    };
    Section {
        head,
        path: path.to_string(),
        count,
        users: code
            .iter()
            .chain(&tests)
            .map(|p| (p.to_string(), None))
            .collect(),
        list: code.into_iter().chain(tests).map(str::to_string).collect(),
        nothing,
        verb: "imports",
        tests: out,
    }
}

/// The files holding `name` as a whole word outside the lines of its definitions `defined`
/// (path, start, end) and other than the files `users` (the resolved users of another
/// definition of it), for a symbol nothing resolved uses (decision 0083): each with its
/// matching lines, code and test files first, each group by path; and how many files were not
/// searched (`occurrences::word_lines`).
fn by_text<'f>(
    files: &'f [File],
    checkout: &Checkout,
    repo: &Repo,
    contents: &crate::occurrences::Texts,
    name: &str,
    (defined, users): (&[(&str, usize, usize)], &HashSet<&str>),
) -> Result<(Vec<(&'f str, usize)>, usize)> {
    let (lines, skipped) = crate::occurrences::word_lines(files, checkout, repo, contents, name)?;
    // (not code or tests, path, lines outside the definitions)
    let mut found: Vec<(bool, &str, usize)> = lines
        .into_iter()
        .filter(|(f, _)| !users.contains(f.path.as_str()))
        .filter_map(|(f, lines)| {
            let inside = |l: usize| {
                defined
                    .iter()
                    .any(|&(p, a, b)| p == f.path && (a..=b).contains(&l))
            };
            let n = lines.into_iter().filter(|&l| !inside(l)).count();
            (n > 0).then_some((f.kind != "code" && f.kind != "test", f.path.as_str(), n))
        })
        .collect();
    found.sort_unstable();
    Ok((found.into_iter().map(|(_, p, n)| (p, n)).collect(), skipped))
}

/// The by-text list (decision 0083) as ` path (lines), …`: at most [`MAX_MENTIONS`] files and
/// `room` bytes of them, then `, … N more` (` … N more` when none fits).
fn text_list(named_in: &[(&str, usize)], room: usize) -> String {
    let mut list = String::new();
    let mut shown = 0;
    for &(path, n) in named_in.iter().take(MAX_MENTIONS) {
        let item = format!(" {path} ({n})");
        let sep = usize::from(shown > 0);
        if list.len() + sep + item.len() > room {
            break;
        }
        if shown > 0 {
            list.push(',');
        }
        list.push_str(&item);
        shown += 1;
    }
    match named_in.len() - shown {
        0 => {}
        more if shown == 0 => list.push_str(&format!(" … {more} more")),
        more => list.push_str(&format!(", … {more} more")),
    }
    list
}

/// File texts read to check a method's users: the reader opened on first need, each file of
/// the symbol graph read once.
#[derive(Default)]
struct Texts {
    reader: Option<Reader>,
    by_file: HashMap<usize, Option<String>>,
}

/// The text of the symbol graph's file `f` (at `path`), read once through `reader`.
fn cached_text<'t>(
    by_file: &'t mut HashMap<usize, Option<String>>,
    reader: &Reader,
    files: &[File],
    f: usize,
    path: &str,
) -> Option<&'t str> {
    by_file
        .entry(f)
        .or_insert_with(|| {
            files
                .binary_search_by(|x| x.path.as_str().cmp(path))
                .ok()
                .and_then(|i| file_text(reader, &files[i]).ok().flatten())
        })
        .as_deref()
}

/// Whether a line of code reads the member `name` of something other than `this` or `super`:
/// `x.name`, `x?.name`, `x\n  .name`, with no identifier character after it; a spread
/// (`...name`) and a comment line do not (decision 0082).
fn reads_member(line: &str, name: &str) -> bool {
    let code = line.trim_start();
    if code.starts_with("//") || code.starts_with('*') || code.starts_with("/*") {
        return false;
    }
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    line.match_indices(name).any(|(i, _)| {
        let before = &line[..i];
        let Some(object) = before.strip_suffix('.') else {
            return false;
        };
        let object = object.strip_suffix('?').unwrap_or(object);
        let receiver = object.trim_end_matches(ident);
        let word = &object[receiver.len()..];
        !object.ends_with('.')
            && !((word == "this" || word == "super") && !receiver.ends_with('.'))
            && !line[i + name.len()..].starts_with(ident)
    })
}

/// The section of the symbol node `id`: its pointer line, its users from the symbol graph (for
/// a method, the users of its class, other than the method itself, whose own lines mention its
/// name, and in TypeScript the symbols reading `.name` in the files using the class) and its
/// tests.
fn node_section(
    checkout: &Checkout,
    files: &[File],
    graph: &Graph,
    sg: &SymbolGraph,
    test_code: TestCode,
    id: u32,
    texts: &mut Texts,
) -> Result<Section> {
    let n = sg.node(id);
    let gf = &sg.files()[n.file];
    let s = gf.symbol(n.symbol.expect("a symbol node"));
    let name = s.name.as_str();
    let body = pointer::symbol_body(&s.signature, name, s.parent.as_deref(), s.doc.as_deref());
    let head = pointer::format(&gf.path, s.start, s.end, &body, &gf.hash);
    // A Rust `mod name;` stands for its file, which the paths naming the module resolve to: its
    // impact is the file's (fifth audit V9).
    if s.kind == "module" && crate::imports::of(&gf.path) == Some(Imports::Rust) {
        let spec = match &s.parent {
            None => format!("self::{name}"),
            Some(m) => format!("self::{m}::{name}"),
        };
        let file = graph
            .path_index(&gf.path)
            .and_then(|i| graph.resolved_whole(i, &spec))
            .filter(|&(_, whole)| whole)
            .map(|(at, _)| graph.paths[at].as_str());
        if let Some(file) = file {
            let head = format!("{head}\nmodule file {file}");
            let inline = test_code.1(file);
            let direct = graph.importers(file);
            return Ok(section(head, file, direct, files, graph, test_code, inline));
        }
    }
    // The node whose users count: the symbol, or for a method its class.
    let node = match &s.parent {
        None => Some(id),
        Some(class) => gf
            .symbols()
            .position(|x| x.parent.is_none() && &x.name == class)
            .map(|k| sg.symbol_node(n.file, k)),
    };
    let mut users: Vec<u32> = node.map(|c| sg.used_by(c).to_vec()).unwrap_or_default();
    if s.parent.is_some() {
        if texts.reader.is_none() {
            texts.reader = Some(SharedReader::open(checkout)?.reader());
        }
        let reader = texts.reader.as_ref().expect("opened above");
        let by_file = &mut texts.by_file;
        let resolved = sg.used_by(id);
        // The users listed on their own: the class's (they stay when they mention the name),
        // the method's resolved ones, and the method itself, which its own lines name.
        let mut listed: HashSet<u32> = users.iter().chain(resolved).copied().collect();
        listed.insert(id);
        // The files using the class, and its own: a TypeScript method's uses through an
        // instance are looked for there (decision 0082).
        let mut through: Vec<usize> = users.iter().map(|&u| sg.node(u).file).collect();
        through.push(n.file);
        // A method refers to its own class often; it is no user of itself.
        users.retain(|&u| {
            if u == id {
                return false;
            }
            let un = sg.node(u);
            let uf = &sg.files()[un.file];
            let Some(text) = cached_text(by_file, reader, files, un.file, &uf.path) else {
                return false;
            };
            match un.symbol {
                Some(k) => {
                    let x = uf.symbol(k);
                    // A class's members (its symbols inside its lines) count apart: a mention in
                    // the class's own lines, or in a member not listed on its own (twelfth
                    // audit T4).
                    let members: Vec<(usize, usize, u32)> = uf
                        .symbols()
                        .enumerate()
                        .filter(|(_, m)| {
                            x.parent.is_none()
                                && m.parent.as_deref() == Some(x.name.as_str())
                                && m.start >= x.start
                                && m.end <= x.end
                        })
                        .map(|(j, m)| (m.start, m.end, sg.symbol_node(un.file, j)))
                        .collect();
                    let ranges: Vec<(usize, usize)> =
                        members.iter().map(|&(a, b, _)| (a, b)).collect();
                    changed::own_lines(text, x.start, x.end, &ranges)
                        .iter()
                        .any(|l| mentions(l, name))
                        || members.iter().any(|&(a, b, j)| {
                            !listed.contains(&j) && lines_of(text, a, b).any(|l| mentions(l, name))
                        })
                }
                None => mentions(text, name),
            }
        });
        // A TypeScript method: in each of those files, the innermost symbol (else the file)
        // holding a line that reads a member of its name from something other than `this` or
        // `super` (`store.m(…)`, `x?.m`), as an instance of the class the file holds may
        // (decision 0082).
        if crate::imports::of(&gf.path) == Some(Imports::TypeScript) {
            through.sort_unstable();
            through.dedup();
            for f in through {
                let uf = &sg.files()[f];
                let Some(text) = cached_text(by_file, reader, files, f, &uf.path) else {
                    continue;
                };
                for (i, line) in text.lines().enumerate() {
                    if !reads_member(line, name) {
                        continue;
                    }
                    let at = i + 1;
                    let user = uf
                        .symbols()
                        .enumerate()
                        .filter(|(_, x)| x.start <= at && at <= x.end)
                        .min_by_key(|(_, x)| x.end - x.start)
                        .map_or(sg.file_node(f), |(k, _)| sg.symbol_node(f, k));
                    if user != id {
                        users.push(user);
                    }
                }
            }
        }
        // Its own resolved users (TypeScript's `this.m()`, `super.m()`, `C.m()`, decision 0051;
        // Rust's `Type::m()`, decision 0063); a method of another language has none.
        users.extend(resolved);
        users.sort_unstable();
        users.dedup();
    }
    Ok(symbol_section(
        head, &gf.path, files, graph, sg, test_code, users,
    ))
}

/// The users and tests of one symbol defined in `path`. Users: non-test ones first, then tests
/// (of test files, or test code in another file), each by path then line, a file-level use as
/// the path alone.
fn symbol_section(
    head: String,
    path: &str,
    files: &[File],
    graph: &Graph,
    sg: &SymbolGraph,
    (is_test, inline_of, sg_code): TestCode,
    users: Vec<u32>,
) -> Section {
    // (test code, path, start, line, label and end)
    type Using<'g> = (bool, &'g str, usize, String, Option<(String, usize)>);
    let mut users: Vec<Using> = users
        .into_iter()
        .map(|id| {
            let u = sg.node(id);
            let f = &sg.files()[u.file];
            match u.symbol {
                Some(k) => {
                    let s = f.symbol(k);
                    let label = label(&s.name, s.parent.as_deref());
                    let line = format!("{}:{}-{}  {label}", f.path, s.start, s.end);
                    let end = Some((label, s.end));
                    (sg.is_test_node(id), f.path.as_str(), s.start, line, end)
                }
                None => (f.is_test(), f.path.as_str(), 0, f.path.clone(), None),
            }
        })
        .collect();
    users.sort();
    let mut user_files: Vec<&str> = users.iter().map(|u| u.1).collect();
    user_files.sort_unstable();
    user_files.dedup();
    let test_files: BTreeSet<&str> = users.iter().filter(|u| u.0).map(|u| u.1).collect();
    // A file whose test code uses it is among its tests; the defining file's own, first.
    let is_test = |p: &str| is_test(p) || test_files.contains(p);
    let out = tests_of(
        path,
        test_files.contains(path) && !is_test_in(files, path),
        &user_files,
        files,
        graph,
        (&is_test, inline_of, sg_code),
        (
            "uses it",
            "inline tests of a user",
            "same name as a user",
            "imports a user",
        ),
    );
    // A file counts among the tests only when all its users are test code; a file with test
    // and other users is not a test file (fifth audit R3).
    let test_files = test_files
        .iter()
        .filter(|&&f| users.iter().all(|u| u.1 != f || u.0))
        .count();
    let nothing = users.is_empty() && out.is_empty();
    let count = match users.len() {
        _ if nothing => "nothing uses it and no test covers it".to_string(),
        0 => "nothing uses it".to_string(),
        n => {
            let f = user_files.len();
            let mut line = format!(
                "{n} use{} in {f} file{}",
                if n == 1 { "" } else { "s" },
                if f == 1 { "" } else { "s" }
            );
            if test_files > 0 {
                line.push_str(&format!(", {test_files} of them tests"));
            }
            line + ":"
        }
    };
    Section {
        head,
        path: path.to_string(),
        count,
        users: users
            .iter()
            .map(|u| {
                let at = u.4.clone().map(|(label, end)| (label, u.2, end));
                (u.1.to_string(), at)
            })
            .collect(),
        list: users.into_iter().map(|u| u.3).collect(),
        nothing,
        verb: "uses",
        tests: out,
    }
}
