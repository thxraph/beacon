//! `impact`: the files that import a file or a symbol and the tests that cover it, from the
//! import graph of one worktree's view. See docs/architecture.md#impact.

mod changed;

pub(crate) use changed::against_head;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
    pub target: String,
    #[serde(default)]
    pub budget: Option<usize>,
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
        )?;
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
        })
    }

    /// The index of `path` among the view's paths.
    pub fn path_index(&self, path: &str) -> Option<usize> {
        self.paths.binary_search_by(|p| p.as_str().cmp(path)).ok()
    }

    /// How many paths the view has.
    pub fn path_count(&self) -> usize {
        self.paths.len()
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

/// Calls `hit(from, specifier, to, whole)` for each import edge of the view's `files` (in path
/// order) that resolves to a path of `paths`, `from` being the importing file's index in
/// `files`, by the resolver of the importing file's language (`imports`). `paths` may hold
/// paths that `files` does not (a deleted file, to find what imported it).
fn each_resolved(
    store: &Store,
    checkout: &Checkout,
    id: i64,
    files: &[File],
    paths: &HashSet<&str>,
    mut hit: impl FnMut(u32, &str, &str, bool),
) -> Result<()> {
    let mut by_blob: Vec<(i64, u32)> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.blob_id, i as u32))
        .collect();
    by_blob.sort_unstable();
    let context = crate::imports::Context::read(store, checkout, files, paths)?;
    let resolver = context.resolver(files);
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
    each_resolved(store, checkout, id, files, &paths, |from, _, to, _| {
        if gone.contains(&to) {
            out.entry(to.to_string())
                .or_default()
                .push(files[from as usize].path.as_str());
        }
    })?;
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

/// What one file or symbol contributes to the answer.
struct Section {
    /// Its path line, or a symbol's pointer line.
    head: String,
    path: String,
    /// The line before the list: who imports or uses it, or that nothing does.
    count: String,
    /// Importers or users, non-test ones first.
    list: Vec<String>,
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

/// The symbol nodes `raw` names (`name` or `Class.method`), found exactly (case included): for a
/// plain name the top-level symbols when there are any, else methods. Exported first, then by
/// path and line. Also whether they are top-level symbols, so their users are resolved ones.
/// `impact` and `graph.symbol` both look names up here.
pub fn named(sg: &SymbolGraph, raw: &str) -> (Vec<u32>, bool) {
    let (parent, name) = match raw.rsplit_once('.') {
        Some((p, n)) => (Some(p), n),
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

/// `impact`, with the symbol graph from `symbols`, asked for only when the target is a symbol.
pub fn impact_with(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    t: &Target,
) -> Result<String> {
    let budget = t.budget.unwrap_or(repo.budget());
    if t.target.trim() == CHANGED {
        return changed::changed(store, checkout, repo, graph, symbols, budget);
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
    if target.is_some() {
        let direct = graph.importers(&path);
        sections.push(section(
            file_head(repo, &path),
            &path,
            direct,
            &files,
            graph,
            (&is_test, &inline_of),
            inline_of(&path),
        ));
    } else {
        let sg = sg.as_deref().expect("built for a symbol");
        let (found, resolved) = named(sg, raw);
        // One section per defining file, for its first symbol of the name.
        let mut seen = HashSet::new();
        let definers: Vec<u32> = found
            .into_iter()
            .filter(|&id| seen.insert(sg.node(id).file))
            .collect();
        if definers.is_empty() {
            return Ok(format!("no file or symbol matches {raw}"));
        }
        let name = raw.rsplit_once('.').map_or(raw, |(_, n)| n);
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
        first = if resolved {
            seen
        } else {
            format!("approximate: users of its class that mention {name}; {seen}")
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
                (&is_test, &inline_of),
                id,
                &mut texts,
            )?);
        }
    }

    // Fixed lines are always kept; importer and user lists share what the budget leaves.
    let mut run_tests: Vec<&str> = Vec::new();
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    for s in &sections {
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
    let last = run_line(repo, &run_tests, &files).unwrap_or_default();

    let fixed_bytes: usize = std::iter::once(&first)
        .chain(parts.iter().map(|(f, _)| f))
        .chain(std::iter::once(&last))
        .filter(|s| !s.is_empty())
        .map(|s| s.len() + 1)
        .sum();
    let mut room = (budget * 4).saturating_sub(fixed_bytes);
    let mut out: Vec<String> = Vec::new();
    if !first.is_empty() {
        out.push(first);
    }
    for (fixed, list) in parts {
        out.push(fixed);
        push_cut(&mut out, &list, &mut room);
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

/// Whether a test file is one to run: a Rust file under its package's `tests/` folder only when
/// it is a test target (`cargo_target`); any other there (`tests/common/mod.rs`,
/// `tests/common/helpers.rs`) is a module of the integration tests that declare it (fifth audit
/// U10, V2). `files` are in path order.
fn runnable(path: &str, files: &[File]) -> bool {
    crate::imports::of(path) != Some(Imports::Rust)
        || package_tests(path, files).is_none_or(|rest| cargo_target(rest).is_some())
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

/// How `impact` tells test code: whether a file is all test code, and whether a file that is
/// not holds some (inline tests).
type TestCode<'a> = (&'a dyn Fn(&str) -> bool, &'a dyn Fn(&str) -> bool);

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

/// The `run:` line of `impact`: `run_lines` with the profile's test command; none without a
/// command or without tests. `files` are in path order.
fn run_line(repo: &Repo, tests: &[&str], files: &[File]) -> Option<String> {
    let cmd = repo.profile.as_ref()?.profile.tests.command.as_deref()?;
    if tests.is_empty() {
        return None;
    }
    let lines = run_lines(cmd, tests, files);
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The lines that run `tests` (test files, or for a module's pack the folders of its tests
/// that are not Rust's) with the test command `cmd`: `cmd` with `{files}` replaced by the
/// first `MAX_TESTS`. A Rust test file goes into it only when it is Cargo's and runs every test
/// (no `{files}`, which Cargo would take for a test name filter); else the Rust tests that are
/// test targets or modules (`runnable`) are named on a line of their own as the `cargo test`
/// each needs (fifth audit R2, V8). A command without `{files}` is kept beside that line, since
/// it may run the Rust tests too (`just test`: fifth audit V7); one with `{files}` is left out
/// when only Rust tests are left for it. A PHP test file goes into it only when it is a PHP
/// runner's (`php_runner`); else the PHP tests are named last, on a line of their own for
/// PHPUnit, and when they are all the tests a command without `{files}` that is not Cargo's is
/// kept beside it, as for Rust. A Python test file goes into it only when it is Python's
/// (`python_command`); else the Python tests are named on a line of their own for pytest, before
/// the PHP tests' line, kept beside such a command in the same way. A `conftest.py` is given to
/// pytest as its folder, whose tests it serves. `files` are in path order. Shared by `impact`
/// and `pack`.
pub(crate) fn run_lines(cmd: &str, tests: &[&str], files: &[File]) -> Vec<String> {
    let (php_cmd, python) = (php_runner(cmd), python_command(cmd));
    let (mut php, mut py, mut rest): (Vec<&str>, Vec<String>, Vec<String>) = Default::default();
    for &p in tests {
        match crate::imports::of(p) {
            Some(Imports::Php) if !php_cmd => php.push(p),
            Some(Imports::Python) if !python => push_new(&mut py, pytest_target(p)),
            Some(Imports::Python) => push_new(&mut rest, pytest_target(p)),
            _ => push_new(&mut rest, p.to_string()),
        }
    }
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    if php.is_empty() && py.is_empty() {
        return lines_but_php(cmd, &rest, files);
    }
    let whole = !cmd.contains("{files}");
    let mut out = if !rest.is_empty() {
        lines_but_php(cmd, &rest, files)
    } else if whole && cmd.split_whitespace().next() != Some("cargo") {
        vec![format!("run: {cmd}")]
    } else {
        Vec::new()
    };
    if !py.is_empty() {
        let chosen: Vec<&str> = py.iter().take(MAX_TESTS).map(String::as_str).collect();
        out.push(format!("run the Python tests: pytest {}", chosen.join(" ")));
    }
    if !php.is_empty() {
        let chosen: Vec<&str> = php.iter().take(MAX_TESTS).copied().collect();
        out.push(format!(
            "run the PHP tests: vendor/bin/phpunit {}",
            chosen.join(" ")
        ));
    }
    out
}

/// Pushes `item` unless `list` holds it.
fn push_new(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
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

/// Whether the test command runs PHP tests: its program is PHPUnit, Pest, ParaTest, `php` or
/// Composer (`composer test`), by its file name.
fn php_runner(cmd: &str) -> bool {
    let program = cmd.split_whitespace().next().unwrap_or("");
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let stem = [".bat", ".phar", ".exe"]
        .iter()
        .find_map(|e| name.strip_suffix(e))
        .unwrap_or(&name);
    matches!(stem, "phpunit" | "pest" | "paratest" | "php" | "composer")
}

/// `run_lines` for `tests`, none of them a PHP test left for its own line.
fn lines_but_php(cmd: &str, tests: &[&str], files: &[File]) -> Vec<String> {
    let whole = !cmd.contains("{files}");
    let cargo = cmd.split_whitespace().next() == Some("cargo") && whole;
    let (rust, other): (Vec<&str>, Vec<&str>) = tests
        .iter()
        .partition(|p| crate::imports::of(p) == Some(Imports::Rust));
    let line = |tests: &[&str]| {
        let chosen: Vec<&str> = tests.iter().take(MAX_TESTS).copied().collect();
        format!("run: {}", cmd.replace("{files}", &chosen.join(" ")))
    };
    if rust.is_empty() || cargo {
        return vec![line(tests)];
    }
    let mut out = Vec::new();
    if !other.is_empty() || whole {
        out.push(line(&other));
    }
    let mut commands: Vec<String> = Vec::new();
    for p in rust.iter().filter(|p| runnable(p, files)).take(MAX_TESTS) {
        let c = cargo_test(p, files);
        if !commands.contains(&c) {
            commands.push(c);
        }
    }
    // A module filter another one holds adds nothing (`store::tests::deeper::` beside
    // `store::tests::`).
    let filters: Vec<String> = commands
        .iter()
        .filter_map(|c| c.strip_prefix("cargo test ").filter(|f| f.ends_with("::")))
        .map(str::to_string)
        .collect();
    commands.retain(|c| {
        c.strip_prefix("cargo test ").is_none_or(|f| {
            !filters
                .iter()
                .any(|o| f.len() > o.len() && f.starts_with(o.as_str()))
        })
    });
    if !commands.is_empty() {
        out.push(format!("run the Rust tests: {}", commands.join("; ")));
    }
    out
}

/// Whether a test command runs Python's tests: it calls `pytest` (`uv run pytest`,
/// `python -m pytest`), or it starts with a Python interpreter.
fn python_command(cmd: &str) -> bool {
    let mut words = cmd.split_whitespace();
    let first = words.next().unwrap_or("");
    let name = |w: &str| w.rsplit(['/', '\\']).next().unwrap_or(w).to_string();
    name(first).starts_with("python")
        || std::iter::once(first)
            .chain(words)
            .any(|w| matches!(name(w).as_str(), "pytest" | "py.test"))
}

/// The `cargo test` that runs the tests of the Rust file `path`: `--test <name>` for an
/// integration test (its package's `tests/<name>.rs` or `tests/<name>/main.rs`), else a filter
/// by its module path under `src/` (`src/store/mod.rs`: `store::`; `src/store/tests/mod.rs`:
/// `store::tests::`), else every test. `files` are in path order.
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
/// of any folder above it, directly or under the end of the path from there to the file
/// (`src/shop/money.py` has `tests/test_money.py` and `tests/shop/test_money.py`), by path.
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
    let mut wanted: Vec<String> = Vec::new();
    let under = |folder: &str, name: &str| match folder {
        "" => name.to_string(),
        f => format!("{f}/{name}"),
    };
    for n in &names {
        wanted.push(under(dir, n));
        // Each folder above the file (`segs[..a]`), and from there each end of the rest.
        for a in 0..=segs.len() {
            for t in ["tests", "test"] {
                for s in a..=segs.len() {
                    let mut folder: Vec<&str> = segs[..a].to_vec();
                    folder.push(t);
                    folder.extend(&segs[s..]);
                    wanted.push(under(&folder.join("/"), n));
                }
            }
        }
    }
    let mut out: Vec<&str> = wanted
        .iter()
        .filter_map(|p| file_in(files, p))
        .filter(|f| f.kind == "test" && f.path != path)
        .map(|f| f.path.as_str())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// For a Rust file under a package's `src/`, the package's `tests/<stem>.rs` and
/// `tests/<stem>/main.rs` (`src/cli.rs` has `tests/cli.rs`; `src/store/mod.rs` has
/// `tests/store.rs`); none for a crate root.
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
    [
        format!("{package}tests/{stem}.rs"),
        format!("{package}tests/{stem}/main.rs"),
    ]
    .iter()
    .filter_map(|p| file_in(files, p))
    .filter(|f| f.kind == "test")
    .map(|f| f.path.as_str())
    .collect()
}

/// For a PHP file `<stem>.php`, the PHPUnit tests `<stem>Test.php` beside it and under the
/// `tests/` folder of its package, at the same path below it as the file is below its last
/// `src/`, `app/` or `lib/` folder, or one folder deeper (a suite: `tests/Unit/…`):
/// `src/Foo/Bar.php` has `tests/Foo/BarTest.php` and `tests/Unit/Foo/BarTest.php`.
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
    let mut wanted = package.to_vec();
    wanted.push("tests");
    let tests = format!("{}/", wanted.join("/"));
    let tail = rel
        .iter()
        .copied()
        .chain(std::iter::once(test.as_str()))
        .collect::<Vec<_>>()
        .join("/");
    let mut out: Vec<&str> = Vec::new();
    if let Some(f) = file_in(files, &under(dir, &test)).filter(|f| f.kind == "test") {
        out.push(&f.path);
    }
    let first = files.partition_point(|f| f.path.as_str() < tests.as_str());
    for f in files[first..]
        .iter()
        .take_while(|f| f.path.starts_with(&tests))
    {
        let rest = &f.path[tests.len()..];
        let suite = rest
            .strip_suffix(&tail)
            .is_some_and(|s| s.is_empty() || (s.ends_with('/') && !s[..s.len() - 1].contains('/')));
        if suite && f.kind == "test" {
            out.push(&f.path);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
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

/// The tests of the file `path`, given `direct`, the files that import or use it: the file
/// itself when it holds test code (`inline`, `inline tests`), test files named after it
/// (`same name`), the test files among `direct` (`why.0`), the files among `direct` that hold
/// inline tests (`why.1`), the Rust integration tests named after a Rust file among `direct`
/// (`why.2`), test files importing one of `direct` (`why.3`); in that order, each group by
/// path, without repeats, and without a test file that is no test target (`runnable`).
fn tests_of(
    path: &str,
    inline: bool,
    direct: &[&str],
    files: &[File],
    graph: &Graph,
    (is_test, inline_of): TestCode,
    why: (&'static str, &'static str, &'static str, &'static str),
) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    if inline {
        out.push((path.to_string(), "inline tests"));
    }
    let mut seen: HashSet<&str> = HashSet::from([path]);
    for p in same_name_tests(path, files) {
        if runnable(p, files) && seen.insert(p) {
            out.push((p.to_string(), "same name"));
        }
    }
    let mut first: Vec<&str> = direct.iter().copied().filter(|p| is_test(p)).collect();
    first.sort_unstable();
    for p in first {
        if runnable(p, files) && seen.insert(p) {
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
        if runnable(p, files) && seen.insert(p) {
            out.push((p.to_string(), why.2));
        }
    }
    let second: BTreeSet<&str> = direct
        .iter()
        .flat_map(|d| graph.importers(d))
        .filter(|p| is_test(p))
        .collect();
    for p in second {
        if runnable(p, files) && seen.insert(p) {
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
        list: code.into_iter().chain(tests).map(str::to_string).collect(),
        nothing,
        verb: "imports",
        tests: out,
    }
}

/// File texts read to check a method's users: the reader opened on first need, each file of
/// the symbol graph read once.
#[derive(Default)]
struct Texts {
    reader: Option<Reader>,
    by_file: HashMap<usize, Option<String>>,
}

/// The section of the symbol node `id`: its pointer line, its users from the symbol graph (for
/// a method, the users of its class, other than the method itself, whose own lines mention its
/// name) and its tests.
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
        // A method refers to its own class often; it is no user of itself.
        users.retain(|&u| {
            if u == id {
                return false;
            }
            let un = sg.node(u);
            let uf = &sg.files()[un.file];
            let text = by_file.entry(un.file).or_insert_with(|| {
                files
                    .binary_search_by(|f| f.path.as_str().cmp(&uf.path))
                    .ok()
                    .and_then(|i| file_text(reader, &files[i]).ok().flatten())
            });
            let Some(text) = text else { return false };
            match un.symbol {
                Some(k) => {
                    let x = uf.symbol(k);
                    lines_of(text, x.start, x.end).any(|l| mentions(l, name))
                }
                None => mentions(text, name),
            }
        });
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
    (is_test, inline_of): TestCode,
    users: Vec<u32>,
) -> Section {
    let mut users: Vec<(bool, &str, usize, String)> = users
        .into_iter()
        .map(|id| {
            let u = sg.node(id);
            let f = &sg.files()[u.file];
            match u.symbol {
                Some(k) => {
                    let s = f.symbol(k);
                    let label = label(&s.name, s.parent.as_deref());
                    let line = format!("{}:{}-{}  {label}", f.path, s.start, s.end);
                    (sg.is_test_node(id), f.path.as_str(), s.start, line)
                }
                None => (f.is_test(), f.path.as_str(), 0, f.path.clone()),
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
        (&is_test, inline_of),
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
        list: users.into_iter().map(|u| u.3).collect(),
        nothing,
        verb: "uses",
        tests: out,
    }
}
