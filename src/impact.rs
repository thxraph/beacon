//! `impact`: the files that import a file or a symbol and the tests that cover it, from the
//! import graph of one worktree's view. See docs/architecture.md#impact.

use crate::git::{Checkout, SharedReader};
use crate::locate::{file_text, worktree};
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use crate::symgraph::{self, SymbolGraph};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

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
    /// Workspace package name to its entry file.
    entries: HashMap<String, String>,
    /// For each path, where its specifiers start in `spec_hashes` and `spec_targets`; one more
    /// at the end.
    spec_at: Vec<u32>,
    /// Each path's specifiers that resolve, by the hash of the text as written (`spec_hash`),
    /// sorted per path, without repeats.
    spec_hashes: Vec<u64>,
    /// Beside each, the path index it resolves to, `STANDS_IN` set when a workspace package's
    /// entry stands in for a sub-path that names no file.
    spec_targets: Vec<u32>,
}

/// In `spec_targets`: the target is a package entry standing in for the file named.
const STANDS_IN: u32 = 1 << 31;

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
        let mut by_blob: Vec<(i64, u32)> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.blob_id, i as u32))
            .collect();
        by_blob.sort_unstable();
        let entries: HashMap<String, String> =
            crate::modules::workspace_packages(checkout, &files)?
                .into_iter()
                .filter_map(|(name, dir)| {
                    ENTRY_FILES
                        .iter()
                        .map(|e| format!("{dir}/{e}"))
                        .find(|p| paths.contains(p.as_str()))
                        .map(|p| (name, p))
                })
                .collect();
        let mut stmt = store.conn.prepare(
            "SELECT blob_id, target FROM import_edge WHERE blob_id IN
                 (SELECT b.id FROM view v JOIN blob b ON b.hash = v.hash WHERE v.worktree_id = ?1)",
        )?;
        let rows = stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut importers: Vec<Vec<u32>> = vec![Vec::new(); files.len()];
        let mut specs: Vec<Vec<(u64, u32)>> = vec![Vec::new(); files.len()];
        let mut buf = String::new();
        for row in rows {
            let (blob, spec) = row?;
            let first = by_blob.partition_point(|(b, _)| *b < blob);
            for &(_, from) in by_blob[first..].iter().take_while(|(b, _)| *b == blob) {
                let path = files[from as usize].path.as_str();
                if let Some((to, exact)) = resolve_file(path, &spec, &paths, &entries, &mut buf) {
                    let at = index[to];
                    let flag = if exact { 0 } else { STANDS_IN };
                    specs[from as usize].push((spec_hash(&spec), at | flag));
                    if to != path {
                        importers[at as usize].push(from);
                    }
                }
            }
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
            entries,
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

    /// What a specifier written in the file at path index `from` resolved to when the graph was
    /// built (`resolve_file`): a path index, and whether it is the file named. `None` for a
    /// specifier that resolves to nothing or that the file's import edges do not hold.
    pub fn resolved(&self, from: usize, spec: &str) -> Option<(usize, bool)> {
        let range = self.spec_at[from] as usize..self.spec_at[from + 1] as usize;
        let i = self.spec_hashes[range.clone()]
            .binary_search(&spec_hash(spec))
            .ok()?;
        let t = self.spec_targets[range.start + i];
        Some(((t & !STANDS_IN) as usize, t & STANDS_IN == 0))
    }

    /// The view's paths, sorted.
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// Workspace package name to its entry file.
    pub fn entries(&self) -> &HashMap<String, String> {
        &self.entries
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

/// The file of the view a specifier written in `from` names: a relative path, tried as
/// written, with `.js`/`.jsx` replaced by `.ts`/`.tsx`, with an extension added, or as a
/// folder's index; or a workspace package name for its entry file, or a sub-path of one for the
/// file it names inside the package's folder, tried the same way, else for the entry file.
/// Anything else is not resolved. `buf` is scratch space.
pub fn resolve<'a>(
    from: &str,
    spec: &str,
    paths: &HashSet<&'a str>,
    entries: &'a HashMap<String, String>,
    buf: &mut String,
) -> Option<&'a str> {
    resolve_file(from, spec, paths, entries, buf).map(|(file, _)| file)
}

/// `resolve`, and whether the file is the one the specifier names: false for a sub-path of a
/// workspace package that names no file, which gives the package's entry file.
pub fn resolve_file<'a>(
    from: &str,
    spec: &str,
    paths: &HashSet<&'a str>,
    entries: &'a HashMap<String, String>,
    buf: &mut String,
) -> Option<(&'a str, bool)> {
    if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
        let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
        return file_at(dir, spec, paths, buf).map(|f| (f, true));
    }
    if let Some(entry) = entries.get(spec) {
        return Some((entry, true));
    }
    let (at, entry) = spec
        .match_indices('/')
        .find_map(|(i, _)| entries.get(&spec[..i]).map(|e| (i, e)))?;
    let dir = ENTRY_FILES
        .iter()
        .find_map(|e| entry.strip_suffix(e))
        .map_or("", |d| d.trim_end_matches('/'));
    Some(match file_at(dir, &spec[at + 1..], paths, buf) {
        Some(file) => (file, true),
        None => (entry.as_str(), false),
    })
}

/// A workspace package's entry file, the first of these its folder holds.
const ENTRY_FILES: [&str; 4] = ["src/index.ts", "src/index.tsx", "index.ts", "index.js"];

/// The file of `paths` the relative path `rel` names from the folder `dir`, tried as written,
/// with `.js`/`.jsx` replaced by `.ts`/`.tsx`, with an extension added, or as a folder's index.
fn file_at<'a>(
    dir: &str,
    rel: &str,
    paths: &HashSet<&'a str>,
    buf: &mut String,
) -> Option<&'a str> {
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    buf.clear();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            buf.push('/');
        }
        buf.push_str(p);
    }
    let base = buf.len();
    let try_with = |buf: &mut String, keep: usize, end: &str| -> Option<&'a str> {
        buf.truncate(keep);
        buf.push_str(end);
        paths.get(buf.as_str()).copied()
    };
    if let Some(hit) = try_with(buf, base, "") {
        return Some(hit);
    }
    for js in [".js", ".jsx"] {
        if buf.ends_with(js) {
            let stem = base - js.len();
            for ts in [".ts", ".tsx"] {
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

/// What a symbol answer is based on and what it cannot see.
const RESOLVED: &str = "from resolved imports and re-exports; not seen: uses through an instance or object, path aliases, external packages";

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
    let files = store::files(store, worktree(store, checkout)?)?;
    let by_path: HashMap<&str, &File> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let is_test = |p: &str| by_path.get(p).is_some_and(|f| f.kind == "test");
    let raw = t.target.trim();
    let path = match pointer::parse(raw) {
        Ok(p) => p.path,
        Err(_) => pointer::normalize(raw),
    };

    let mut first = String::new();
    let mut sections = Vec::new();
    if by_path.contains_key(path.as_str()) {
        let head = match repo.module_of(&path) {
            Some(m) => format!("{path}  (module {})", m.name),
            None => path.clone(),
        };
        sections.push(section(head, &path, &files, graph, &is_test, &mut |_| true));
    } else {
        let (parent, name) = match raw.rsplit_once('.') {
            Some((p, n)) => (Some(p), n),
            None => (None, raw),
        };
        let mut by_blob: HashMap<i64, Vec<&File>> = HashMap::new();
        for f in &files {
            by_blob.entry(f.blob_id).or_default().push(f);
        }
        // Only indexed blobs: the symbol cache holds nothing else (decision 0024).
        let mut blobs: Vec<i64> = files
            .iter()
            .filter(|f| f.indexed)
            .map(|f| f.blob_id)
            .collect();
        blobs.sort_unstable();
        blobs.dedup();
        let mut definers: Vec<(bool, &File, store::StoredSymbol)> = Vec::new();
        for s in store::symbols_named_like_in(store, &blobs, name)? {
            if s.name != name || parent.is_some_and(|p| s.parent.as_deref() != Some(p)) {
                continue;
            }
            for &f in by_blob.get(&s.blob_id).into_iter().flatten() {
                definers.push((s.exported, f, s.clone()));
            }
        }
        // A plain name answers for top-level symbols when there are any, else for methods.
        let resolved = parent.is_none() && definers.iter().any(|d| d.2.parent.is_none());
        if resolved {
            definers.retain(|d| d.2.parent.is_none());
        }
        definers.sort_by(|a, b| (!a.0, &a.1.path, a.2.start).cmp(&(!b.0, &b.1.path, b.2.start)));
        let mut seen = HashSet::new();
        definers.retain(|d| seen.insert(d.1.path.clone()));
        if definers.is_empty() {
            return Ok(format!("no file or symbol matches {raw}"));
        }
        first = if resolved {
            RESOLVED.to_string()
        } else {
            format!("approximate: users of its class that mention {name}; {RESOLVED}")
        };
        if definers.len() > MAX_DEFINERS {
            first.push_str(&format!(
                "\n… {} more files define {name}",
                definers.len() - MAX_DEFINERS
            ));
        }
        let sg = symbols()?;
        let reader = SharedReader::open(checkout)?.reader();
        let mut texts: HashMap<String, Option<String>> = HashMap::new();
        for (_, f, s) in definers.iter().take(MAX_DEFINERS) {
            let body =
                pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref());
            let head = pointer::format(&f.path, s.start, s.end, &body, &f.hash);
            // The node whose users count: the symbol, or for a method its class.
            let class = s.parent.as_deref().unwrap_or(&s.name);
            let node = sg.file_of(&f.path).and_then(|i| {
                let file = &sg.files()[i];
                file.symbols()
                    .position(|x| {
                        x.parent.is_none()
                            && x.name == class
                            && (s.parent.is_some() || x.start == s.start)
                    })
                    .map(|k| sg.symbol_node(i, k))
            });
            let mut users: Vec<symgraph::Node> = node
                .map(|n| sg.used_by(n).iter().map(|&u| sg.node(u)).collect())
                .unwrap_or_default();
            if s.parent.is_some() {
                users.retain(|u| {
                    let gf = &sg.files()[u.file];
                    let text = texts.entry(gf.path.clone()).or_insert_with(|| {
                        by_path
                            .get(gf.path.as_str())
                            .and_then(|f| file_text(&reader, f).ok().flatten())
                    });
                    let Some(text) = text else { return false };
                    match u.symbol {
                        Some(k) => {
                            let x = gf.symbol(k);
                            let lines: Vec<&str> = text
                                .lines()
                                .skip(x.start.saturating_sub(1))
                                .take(x.end + 1 - x.start)
                                .collect();
                            lines.iter().any(|l| l.contains(name))
                        }
                        None => text.contains(name),
                    }
                });
            }
            sections.push(symbol_section(head, &f.path, &files, graph, &sg, users));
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
        let list = s.list.iter().map(|p| format!("  {p}")).collect();
        parts.push((fixed.join("\n"), list));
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
            after.push(format!("tests to run ({}):", s.tests.len()));
            for (p, why) in s.tests.iter().take(MAX_TESTS) {
                after.push(format!("  {p}  {why}"));
            }
            if s.tests.len() > MAX_TESTS {
                after.push(format!("  … {} more", s.tests.len() - MAX_TESTS));
            }
        }
        if !after.is_empty() {
            parts.push((after.join("\n"), Vec::new()));
        }
    }
    let command = repo
        .profile
        .as_ref()
        .and_then(|l| l.profile.tests.command.as_deref());
    let mut last = String::new();
    if let Some(cmd) = command
        && !run_tests.is_empty()
    {
        let chosen: Vec<&str> = run_tests.iter().take(MAX_TESTS).copied().collect();
        last = format!("run: {}", cmd.replace("{files}", &chosen.join(" ")));
    }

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
        let mut shown = 0;
        for line in &list {
            let more = if shown + 1 < list.len() {
                format!("  … {} more", list.len() - shown - 1).len() + 1
            } else {
                0
            };
            if line.len() + 1 + more > room {
                break;
            }
            room -= line.len() + 1;
            out.push(line.clone());
            shown += 1;
        }
        if shown < list.len() {
            out.push(format!("  … {} more", list.len() - shown));
        }
    }
    if !last.is_empty() {
        out.push(last);
    }
    Ok(out.join("\n"))
}

/// Test files beside `path` whose name starts with its name minus the last extension and a
/// `.`, by path.
fn same_name_tests<'f>(path: &str, files: &'f [File]) -> Vec<&'f str> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    // `user.service.ts` has `user.service.spec.ts`, not `user.controller.spec.ts`.
    let prefix = format!("{}.", name.rsplit_once('.').map_or(name, |(stem, _)| stem));
    files
        .iter()
        .filter(|f| {
            let (d, n) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
            d == dir && n.starts_with(&prefix) && f.kind == "test" && f.path != path
        })
        .map(|f| f.path.as_str())
        .collect()
}

/// The importers and tests of one file, counting only importers `keep` accepts. Tests: test
/// files beside it whose name starts with its name minus the last extension and a `.`, test
/// files importing it, test files importing one of
/// its (kept) importers; in that order, each group by path, without repeats.
fn section(
    head: String,
    path: &str,
    files: &[File],
    graph: &Graph,
    is_test: &dyn Fn(&str) -> bool,
    keep: &mut dyn FnMut(&str) -> bool,
) -> Section {
    let mut direct = graph.importers(path);
    direct.retain(|p| keep(p));
    let (tests, code): (Vec<&str>, Vec<&str>) = direct.iter().partition(|p| is_test(p));
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::from([path]);
    for p in same_name_tests(path, files) {
        if seen.insert(p) {
            out.push((p.to_string(), "same name"));
        }
    }
    for &p in &tests {
        if seen.insert(p) {
            out.push((p.to_string(), "imports it"));
        }
    }
    let second: BTreeSet<&str> = direct
        .iter()
        .flat_map(|d| graph.importers(d))
        .filter(|p| is_test(p))
        .collect();
    for p in second {
        if seen.insert(p) {
            out.push((p.to_string(), "imports an importer"));
        }
    }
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

/// The users and tests of one symbol defined in `path`. Users: non-test ones first, then tests,
/// each by path then line, a file-level use as the path alone. Tests: test files beside it by
/// name, test files that use it, test files importing a file that uses it.
fn symbol_section(
    head: String,
    path: &str,
    files: &[File],
    graph: &Graph,
    sg: &SymbolGraph,
    users: Vec<symgraph::Node>,
) -> Section {
    let mut users: Vec<(bool, &str, usize, String)> = users
        .into_iter()
        .map(|u| {
            let f = &sg.files()[u.file];
            match u.symbol {
                Some(k) => {
                    let s = f.symbol(k);
                    let label = match &s.parent {
                        Some(p) => format!("{p}.{}", s.name),
                        None => s.name.clone(),
                    };
                    let line = format!("{}:{}-{}  {label}", f.path, s.start, s.end);
                    (f.is_test(), f.path.as_str(), s.start, line)
                }
                None => (f.is_test(), f.path.as_str(), 0, f.path.clone()),
            }
        })
        .collect();
    users.sort();
    let user_files: BTreeSet<(bool, &str)> = users.iter().map(|u| (u.0, u.1)).collect();
    let test_files: Vec<&str> = user_files
        .iter()
        .filter(|(t, _)| *t)
        .map(|(_, p)| *p)
        .collect();
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::from([path]);
    for p in same_name_tests(path, files) {
        if seen.insert(p) {
            out.push((p.to_string(), "same name"));
        }
    }
    for &p in &test_files {
        if seen.insert(p) {
            out.push((p.to_string(), "uses it"));
        }
    }
    let kinds: HashMap<&str, &str> = files
        .iter()
        .map(|f| (f.path.as_str(), f.kind.as_str()))
        .collect();
    let second: BTreeSet<&str> = user_files
        .iter()
        .flat_map(|(_, p)| graph.importers(p))
        .filter(|p| kinds.get(p) == Some(&"test"))
        .collect();
    for p in second {
        if seen.insert(p) {
            out.push((p.to_string(), "imports a user"));
        }
    }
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
            if !test_files.is_empty() {
                line.push_str(&format!(", {} of them tests", test_files.len()));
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
