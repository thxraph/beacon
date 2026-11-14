//! `impact`: the files that import a file or a symbol and the tests that cover it, from the
//! import graph of one worktree's view. See docs/architecture.md#impact.

use crate::git::{Checkout, SharedReader};
use crate::locate::{file_text, worktree};
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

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
                    ["src/index.ts", "src/index.tsx", "index.ts", "index.js"]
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
        let mut buf = String::new();
        for row in rows {
            let (blob, spec) = row?;
            let first = by_blob.partition_point(|(b, _)| *b < blob);
            for &(_, from) in by_blob[first..].iter().take_while(|(b, _)| *b == blob) {
                let path = files[from as usize].path.as_str();
                if let Some(to) = resolve(path, &spec, &paths, &entries, &mut buf)
                    && to != path
                {
                    importers[index[to] as usize].push(from);
                }
            }
        }
        for list in &mut importers {
            list.sort_unstable();
            list.dedup();
        }
        Ok(Graph {
            paths: files.into_iter().map(|f| f.path).collect(),
            importers,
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
/// folder's index; or a workspace package name, or a sub-path of one, for its entry file.
/// Anything else is not resolved. `buf` is scratch space.
pub fn resolve<'a>(
    from: &str,
    spec: &str,
    paths: &HashSet<&'a str>,
    entries: &'a HashMap<String, String>,
    buf: &mut String,
) -> Option<&'a str> {
    if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
        let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
        let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        for seg in spec.split('/') {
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
        return None;
    }
    if let Some(entry) = entries.get(spec) {
        return Some(entry);
    }
    spec.match_indices('/')
        .find_map(|(i, _)| entries.get(&spec[..i]))
        .map(String::as_str)
}

/// What one file contributes to the answer.
struct Section {
    /// Its path line, or a symbol's pointer line.
    head: String,
    path: String,
    /// Direct importers, non-test files first, each group by path.
    importers: Vec<String>,
    tested_importers: usize,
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
        definers.sort_by(|a, b| (!a.0, &a.1.path, a.2.start).cmp(&(!b.0, &b.1.path, b.2.start)));
        let mut seen = HashSet::new();
        definers.retain(|d| seen.insert(d.1.path.clone()));
        if definers.is_empty() {
            return Ok(format!("no file or symbol matches {raw}"));
        }
        first = format!("approximate: files that import the defining file and mention {name}");
        if definers.len() > MAX_DEFINERS {
            first.push_str(&format!(
                "\n… {} more files define {name}",
                definers.len() - MAX_DEFINERS
            ));
        }
        let reader = SharedReader::open(checkout)?.reader();
        let mut mentions: HashMap<String, bool> = HashMap::new();
        let mut mentioned = |p: &str| -> bool {
            if let Some(&m) = mentions.get(p) {
                return m;
            }
            let m = by_path
                .get(p)
                .and_then(|f| file_text(&reader, f).ok().flatten())
                .is_some_and(|text| text.contains(name));
            mentions.insert(p.to_string(), m);
            m
        };
        for (_, f, s) in definers.iter().take(MAX_DEFINERS) {
            let body =
                pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref());
            let head = pointer::format(&f.path, s.start, s.end, &body, &f.hash);
            sections.push(section(
                head,
                &f.path,
                &files,
                graph,
                &is_test,
                &mut mentioned,
            ));
        }
    }

    // Fixed lines are always kept; importer lists share what the budget leaves.
    let mut run_tests: Vec<&str> = Vec::new();
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    for s in &sections {
        for (p, _) in &s.tests {
            if !run_tests.contains(&p.as_str()) {
                run_tests.push(p);
            }
        }
        let mut fixed = vec![s.head.clone()];
        let nothing = s.importers.is_empty() && s.tests.is_empty();
        fixed.push(match s.importers.len() {
            _ if nothing => format!("nothing imports {} and no test covers it", s.path),
            0 => "nothing imports it".to_string(),
            n => {
                let mut line = format!("imported by {n} file{}", if n == 1 { "" } else { "s" });
                if s.tested_importers > 0 {
                    line.push_str(&format!(", {} of them tests", s.tested_importers));
                }
                line + ":"
            }
        });
        let importers = s.importers.iter().map(|p| format!("  {p}")).collect();
        parts.push((fixed.join("\n"), importers));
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
                        "no test imports it; module {0} has {n} test files (pack {0})",
                        m.name
                    ));
                }
                None if !nothing => after.push("no test imports it".to_string()),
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
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    // `user.service.ts` has `user.service.spec.ts`, not `user.controller.spec.ts`.
    let prefix = format!("{}.", name.rsplit_once('.').map_or(name, |(stem, _)| stem));
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::from([path]);
    for f in files {
        let (d, n) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        if d == dir && n.starts_with(&prefix) && f.kind == "test" && seen.insert(&f.path) {
            out.push((f.path.clone(), "same name"));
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
    Section {
        head,
        path: path.to_string(),
        tested_importers: tests.len(),
        importers: code.into_iter().chain(tests).map(str::to_string).collect(),
        tests: out,
    }
}
