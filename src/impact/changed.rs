//! `impact --changed`: the symbols the working tree changed against `HEAD` (or `--base`), who
//! uses them, and the tests to run, as text or JSON. See
//! docs/decisions/0032-impact-of-the-uncommitted-change.md and decision 0050.

use super::{
    Graph, Runs, Section, Texts, file_head, importers_of_gone, inline_in, is_test_in, label,
    lines_of, marker, node_section, push_cut, run_line, runnable, runs, section,
    test_code_language, test_file_in, tests_block,
};
use crate::git::{self, Checkout, Hash, SharedReader};
use crate::index::{Extractor, MAX_SIZE, Symbol};
use crate::locate::{file_text_in, worktree};
use crate::profile::Repo;
use crate::store::{self, File, Store};
use crate::symgraph::SymbolGraph;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// The `HEAD` side of a changed file: its symbols, its text, and whether its syntax tree is
/// deeper than `index::MAX_DEPTH`, so it has no symbols to compare.
type Before = Arc<(Vec<Symbol>, String, bool)>;

/// The `HEAD` sides the last call compared, by path and blob hash, so that the next call on the
/// same change parses none of them again. Only the last call's are kept.
static BEFORE: Mutex<Option<HashMap<(String, Hash), Before>>> = Mutex::new(None);

/// Tests only: what `BEFORE_TEXT` runs.
#[cfg(test)]
type Hook = Box<dyn FnOnce(&str)>;

#[cfg(test)]
thread_local! {
    /// Tests only: run once, with the path, just before a changed file's text is read to compare
    /// its symbols, so a test can rewrite the file in between.
    pub(crate) static BEFORE_TEXT: std::cell::RefCell<Option<Hook>> =
        const { std::cell::RefCell::new(None) };
}

/// A container's own lines of `text` (`start..=end`, 1-based) outside its members' line
/// ranges, blank lines left out, so a member added or removed does not change them.
pub(super) fn own_lines<'t>(
    text: &'t str,
    start: usize,
    end: usize,
    members: &[(usize, usize)],
) -> Vec<&'t str> {
    lines_of(text, start, end)
        .zip(start..)
        .filter(|(l, n)| !l.trim().is_empty() && !members.iter().any(|&(a, b)| (a..=b).contains(n)))
        .map(|(l, _)| l)
        .collect()
}

/// `label` (budget room permitting, then `… N more`) followed by `items` joined with `, `.
fn joined(label: &str, items: &[String], room: &mut usize) -> String {
    let mut line = label.to_string();
    for (i, item) in items.iter().enumerate() {
        let sep = if i == 0 { " " } else { ", " };
        let left = items.len() - i - 1;
        let more = if left > 0 {
            format!(" … {left} more").len()
        } else {
            0
        };
        if sep.len() + item.len() + more > *room {
            line.push_str(&format!(" … {} more", items.len() - i));
            return line;
        }
        *room -= sep.len() + item.len();
        line.push_str(sep);
        line.push_str(item);
    }
    line
}

/// A path the working tree changed against `HEAD`: its hash at `HEAD` (none: added) and its
/// file in the view (none: deleted).
pub(crate) type Change<'a> = (&'a str, Option<&'a Hash>, Option<&'a File>);

/// Every path of `head` (`git::head_files`) and of the view's `files`, both in path order,
/// whose content differs or that one side lacks, in path order.
pub(crate) fn against_head<'a>(head: &'a [(String, Hash)], files: &'a [File]) -> Vec<Change<'a>> {
    let mut changes: Vec<Change> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < head.len() || j < files.len() {
        let order = match (head.get(i), files.get(j)) {
            (Some(h), Some(f)) => h.0.as_str().cmp(f.path.as_str()),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        match order {
            std::cmp::Ordering::Less => {
                changes.push((&head[i].0, Some(&head[i].1), None));
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                changes.push((&files[j].path, None, Some(&files[j])));
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                if head[i].1 != files[j].hash {
                    changes.push((&files[j].path, Some(&head[i].1), Some(&files[j])));
                }
                i += 1;
                j += 1;
            }
        }
    }
    changes
}

/// Most files, symbols, tests, uses and users per symbol the JSON answer gives (decision 0050).
const MAX_FILES: usize = 500;
const MAX_SYMBOLS: usize = 1_000;
const MAX_JSON_TESTS: usize = 200;
const MAX_USES: usize = 100;
const MAX_USERS: usize = 50;

/// A changed or added symbol: its file in the symbol graph, its place there, whether it was
/// added, and for a changed one the base's signature.
struct Touched {
    at: usize,
    k: usize,
    added: bool,
    before: Option<String>,
}

/// What `impact --changed` found against the base: the one computation behind the text and the
/// JSON (decision 0050).
struct Found<'a> {
    changes: Vec<Change<'a>>,
    touched: Vec<Touched>,
    /// The base's symbols the worktree lacks, with their paths.
    removed: Vec<(&'a str, Symbol)>,
    /// Changed paths answered by name only: not code or tests of a language with imports.
    other: Vec<String>,
    /// One section per `touched`, in its order.
    symbol_sections: Vec<Section>,
    /// One section per file answered as a file, most importers first.
    file_sections: Vec<Section>,
    /// The tests to run, with why each is there.
    tests: Vec<(String, &'static str)>,
    /// The `run:` lines.
    run: Option<String>,
    /// The changed paths whose content was not read: no symbols compared.
    unread: HashSet<&'a str>,
    /// Every changed file's text read to compare its symbols was the content the view holds.
    /// A file rewritten since the refresh (or unreadable) reads as none, so all its symbols
    /// count as changed: the answer is right for its call, but not kept (decision 0055).
    sure: bool,
    sg: Option<Arc<SymbolGraph>>,
}

/// The symbol sections, most users first, then the file sections.
fn in_order<'s>(symbols: &'s [Section], files: &'s [Section]) -> Vec<&'s Section> {
    let mut out: Vec<&Section> = symbols.iter().collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.list.len()));
    out.extend(files);
    out
}

/// `impact --changed`, as text cut to `budget`: against `base` (any revision), else `HEAD`; and
/// whether every text read to compare symbols was the content the view holds (`Found::sure`).
pub(super) fn changed(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    budget: usize,
    base: Option<&str>,
) -> Result<(String, bool)> {
    let files = store::files_shared(store, worktree(store, checkout)?)?;
    let before = match base {
        Some(rev) => git::rev_files(checkout, rev)?.1,
        None => git::head_files(checkout)?,
    };
    let against = base.unwrap_or("HEAD");
    let found = find(store, checkout, repo, graph, symbols, &files, &before)?;
    if found.changes.is_empty() {
        return Ok((format!("nothing changed against {against}"), true));
    }
    Ok((text(&found, budget, against), found.sure))
}

/// `impact --changed --json` (decision 0050): the same computation as the text, without a
/// budget, with the caps of the JSON contract v1. `name` is the repo's name. Also whether every
/// text read to compare symbols was the content the view holds (`Found::sure`).
pub(crate) fn changed_json(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    name: &str,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    t: &super::Target,
) -> Result<(Value, bool)> {
    let files = store::files_shared(store, worktree(store, checkout)?)?;
    let head = git::head_id(checkout)?;
    let (base, before) = match t.base.as_deref() {
        Some(rev) => {
            let (id, before) = git::rev_files(checkout, rev)?;
            (Some(id), before)
        }
        None => (head.clone(), git::head_files(checkout)?),
    };
    let found = find(store, checkout, repo, graph, symbols, &files, &before)?;
    let mut truncated = false;

    // A deleted path and an added one of the same blob are a rename.
    let mut added: HashMap<&Hash, Vec<usize>> = HashMap::new();
    for (i, (_, before, now)) in found.changes.iter().enumerate().rev() {
        if let (None, Some(f)) = (before, now) {
            added.entry(&f.hash).or_default().push(i);
        }
    }
    let mut from: HashMap<usize, &str> = HashMap::new();
    let mut moved: HashSet<usize> = HashSet::new();
    for (i, (path, before, now)) in found.changes.iter().enumerate() {
        if let (Some(h), None) = (before, now)
            && let Some(to) = added.get_mut(h).and_then(Vec::pop)
        {
            from.insert(to, path);
            moved.insert(i);
        }
    }
    let mut file_list: Vec<Value> = Vec::new();
    for (i, &(path, before, now)) in found.changes.iter().enumerate() {
        if moved.contains(&i) {
            continue;
        }
        let status = match (before, now, from.get(&i)) {
            (_, _, Some(_)) => "renamed",
            (None, _, _) => "added",
            (_, None, _) => "deleted",
            _ => "modified",
        };
        let mut entry = json!({"path": path, "status": status});
        if let Some(old) = from.get(&i) {
            entry["from"] = json!(old);
        }
        if repo.never_indexed(path)
            || now.is_some_and(|f| !f.indexed)
            || found.unread.contains(path)
        {
            entry["indexed"] = json!(false);
        }
        file_list.push(entry);
    }
    if file_list.len() > MAX_FILES {
        file_list.truncate(MAX_FILES);
        truncated = true;
    }

    let mut symbol_list: Vec<Value> = Vec::new();
    if let Some(g) = &found.sg {
        for (t, section) in found.touched.iter().zip(&found.symbol_sections) {
            let f = &g.files()[t.at];
            let s = f.symbol(t.k);
            let id = g.symbol_node(t.at, t.k);
            let mut uses: Vec<Value> = g
                .uses(id)
                .iter()
                .filter(|&&u| u != id)
                .filter_map(|&u| {
                    let n = g.node(u);
                    let used = &g.files()[n.file];
                    let x = used.symbol(n.symbol?);
                    Some(json!({"path": used.path, "name": label(&x.name, x.parent.as_deref())}))
                })
                .collect();
            if uses.len() > MAX_USES {
                uses.truncate(MAX_USES);
                truncated = true;
            }
            let users: Vec<Value> = section
                .users
                .iter()
                .take(MAX_USERS)
                .map(|(path, at)| match at {
                    Some((label, start, end)) => {
                        json!({"path": path, "name": label, "lines": [start, end]})
                    }
                    None => json!({"path": path, "name": null, "lines": null}),
                })
                .collect();
            symbol_list.push(json!({
                "path": f.path,
                "name": label(&s.name, s.parent.as_deref()),
                "kind": s.kind,
                "change": if t.added { "added" } else { "modified" },
                "lines": [s.start, s.end],
                "signature": s.signature,
                "signature_changed": t.before.as_ref().map(|b| *b != s.signature),
                "uses": uses,
                "users": users,
                "users_truncated": section.users.len() > MAX_USERS,
            }));
        }
    }
    for (path, s) in &found.removed {
        symbol_list.push(json!({
            "path": path,
            "name": label(&s.name, s.parent.as_deref()),
            "kind": s.kind,
            "change": "removed",
            "lines": null,
            "signature": s.signature,
            "signature_changed": null,
            "uses": null,
            "users": [],
            "users_truncated": false,
        }));
    }
    symbol_list.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    if symbol_list.len() > MAX_SYMBOLS {
        symbol_list.truncate(MAX_SYMBOLS);
        truncated = true;
    }
    let mut tests: Vec<&str> = found.tests.iter().map(|t| t.0.as_str()).collect();
    if tests.len() > MAX_JSON_TESTS {
        tests.truncate(MAX_JSON_TESTS);
        truncated = true;
    }
    // Every test listed is in a command, not only the text's first 20 (tenth audit I1).
    let run =
        runs(checkout, repo, &tests, &files, MAX_JSON_TESTS).map_or_else(Vec::new, Runs::commands);
    let answer = json!({
        "repo": name,
        "worktree": checkout.root,
        "head": head,
        "base": base,
        "files": file_list,
        "symbols": symbol_list,
        "tests": tests,
        "run": run,
        "truncated": truncated,
    });
    Ok((answer, found.sure))
}

/// Compares the view's `files` (in path order) with the base's (`git::head_files` or
/// `git::rev_files`): the changed paths, the symbols changed, added and removed, their users
/// and the tests to run.
fn find<'a>(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    files: &'a [File],
    base: &'a [(String, Hash)],
) -> Result<Found<'a>> {
    let changes = against_head(base, files);
    if changes.is_empty() {
        return Ok(Found {
            changes,
            touched: Vec::new(),
            removed: Vec::new(),
            other: Vec::new(),
            symbol_sections: Vec::new(),
            file_sections: Vec::new(),
            tests: Vec::new(),
            run: None,
            unread: HashSet::new(),
            sure: true,
            sg: None,
        });
    }

    let reader = SharedReader::open(checkout)?.reader();
    let over_limit = |h: &Hash| reader.blob_size(h).is_ok_and(|n| n > MAX_SIZE as u64);
    let mut worktree_files = None;
    let mut extractor = Extractor::default();
    let mut kept = BEFORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    let mut keep: HashMap<(String, Hash), Before> = HashMap::new();
    let mut sg: Option<Arc<SymbolGraph>> = None;
    let mut touched: Vec<Touched> = Vec::new();
    let mut removed: Vec<(&str, Symbol)> = Vec::new();
    let mut outside: Vec<&str> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    let mut changed_tests: Vec<&str> = Vec::new();
    let mut deleted: Vec<&str> = Vec::new();
    let mut unread_paths: HashSet<&str> = HashSet::new();
    let mut sure = true;
    for &(path, before, now) in &changes {
        let kind = now.map_or_else(|| store::kind_name(path), |f| f.kind.clone());
        if now.is_some() && kind == "test" {
            changed_tests.push(path);
        }
        if !(crate::imports::of(path).is_some() && (kind == "code" || kind == "test")) {
            // A deleted one whose base content is over the indexer's limit was never read
            // either (second look K2); its size alone tells.
            if now.is_none() && before.is_some_and(over_limit) {
                unread_paths.insert(path);
            }
            other.push(path.to_string());
            continue;
        }
        // A deleted file gets what imported it and its tests, below.
        if now.is_none() && kind != "test" {
            deleted.push(path);
        }
        // No symbols compared when nothing of its content may be read (`never_index`), when it
        // is not indexed now (too large, or still pending), or when its base content is over
        // the indexer's limit: it is answered as a file.
        let unread = repo.never_indexed(path)
            || now.is_some_and(|f| !f.indexed)
            || before.is_some_and(over_limit);
        if unread {
            unread_paths.insert(path);
            if now.is_some() && kind != "test" {
                outside.push(path);
            }
            continue;
        }
        // The symbols at the base, with that text: kept from the last call, else extracted now.
        let old_side: Before = match before {
            Some(h) => {
                let key = (path.to_string(), *h);
                let side = match kept.remove(&key) {
                    Some(side) => side,
                    None => match reader.blob(h) {
                        Ok(bytes) => {
                            let got = extractor.extract_within(path, &bytes);
                            Arc::new((
                                got.as_ref().map(|e| e.symbols.clone()).unwrap_or_default(),
                                String::from_utf8_lossy(&bytes).into_owned(),
                                got.is_none(),
                            ))
                        }
                        Err(_) => Before::default(),
                    },
                };
                keep.insert(key, side.clone());
                side
            }
            None => Before::default(),
        };
        let (old, old_text) = (&old_side.0, &old_side.1);
        // The symbols stored for the view's content, with its text.
        let mut current: Option<(usize, Option<String>)> = None;
        if let Some(f) = now {
            if sg.is_none() {
                sg = Some(symbols()?);
            }
            let g = sg.as_ref().expect("built above");
            if let Some(at) = g.file_of(path) {
                #[cfg(test)]
                if let Some(hook) = BEFORE_TEXT.with(|h| h.borrow_mut().take()) {
                    hook(path);
                }
                let text = file_text_in(&reader, &mut worktree_files, f).ok().flatten();
                sure &= text.is_some();
                current = Some((at, text));
            }
        }
        // A side whose syntax tree is over the depth limit has no symbols to compare, which an
        // empty list would show as every symbol of the other side added or removed: the file is
        // answered as a file, as one over the size limit is (decision 0041, 2026-11-24). Only a
        // content stored without symbols is parsed again to tell.
        let deep_now = current.as_ref().is_some_and(|(at, text)| {
            let g = sg.as_ref().expect("built above");
            g.files()[*at].symbols().next().is_none()
                && text
                    .as_deref()
                    .is_some_and(|t| extractor.is_too_deep(path, t.as_bytes()))
        });
        if old_side.2 || deep_now {
            unread_paths.insert(path);
            if now.is_some() && kind != "test" {
                outside.push(path);
            }
            continue;
        }
        // Old symbols by name and parent, each list in order, taken as new ones pair up.
        let mut by_key: HashMap<(&str, Option<&str>), Vec<usize>> = HashMap::new();
        for (k, s) in old.iter().enumerate().rev() {
            by_key
                .entry((s.name.as_str(), s.parent.as_deref()))
                .or_default()
                .push(k);
        }
        let mut any = false;
        if let Some((at, text)) = &current {
            let g = sg.as_ref().expect("built above");
            let now_symbols: Vec<_> = g.files()[*at].symbols().collect();
            for (k, s) in now_symbols.iter().enumerate() {
                let key = (s.name.as_str(), s.parent.as_deref());
                match by_key.get_mut(&key).and_then(Vec::pop) {
                    None => {
                        touched.push(Touched {
                            at: *at,
                            k,
                            added: true,
                            before: None,
                        });
                        any = true;
                    }
                    Some(o) => {
                        let o = &old[o];
                        // A container (a class) counts only its own lines, outside its members'.
                        let (mut new_members, mut old_members) = (Vec::new(), Vec::new());
                        if s.parent.is_none() {
                            new_members = now_symbols
                                .iter()
                                .filter(|m| m.parent.as_deref() == Some(s.name.as_str()))
                                .filter(|m| m.start >= s.start && m.end <= s.end)
                                .map(|m| (m.start, m.end))
                                .collect();
                            old_members = old
                                .iter()
                                .filter(|m| m.parent.as_deref() == Some(o.name.as_str()))
                                .filter(|m| {
                                    m.start_line >= o.start_line && m.end_line <= o.end_line
                                })
                                .map(|m| (m.start_line, m.end_line))
                                .collect();
                        }
                        let same = text.as_ref().is_some_and(|t| {
                            if new_members.is_empty() && old_members.is_empty() {
                                lines_of(t, s.start, s.end).eq(lines_of(
                                    old_text,
                                    o.start_line,
                                    o.end_line,
                                ))
                            } else {
                                own_lines(t, s.start, s.end, &new_members)
                                    == own_lines(old_text, o.start_line, o.end_line, &old_members)
                            }
                        });
                        if !same {
                            touched.push(Touched {
                                at: *at,
                                k,
                                added: false,
                                before: Some(o.signature.clone()),
                            });
                            any = true;
                        }
                    }
                }
            }
        }
        let mut gone: Vec<usize> = by_key.into_values().flatten().collect();
        gone.sort_unstable();
        for &k in &gone {
            removed.push((path, old[k].clone()));
        }
        // A file none of whose symbols changed, or that lost one (what used it still imports
        // the file), is answered as a file too. A changed test file is in the tests already.
        if (!any || !gone.is_empty()) && now.is_some() && kind != "test" {
            outside.push(path);
        }
    }

    *BEFORE.lock().unwrap_or_else(|e| e.into_inner()) = Some(keep);
    drop(worktree_files);

    // A file answered as a file in a language whose files may hold test code needs the symbol
    // graph to tell its importers' test modules and inline tests (fifth audit R4, U3).
    if sg.is_none()
        && outside
            .iter()
            .chain(&deleted)
            .any(|p| test_code_language(p))
    {
        sg = Some(symbols()?);
    }
    let is_test = |p: &str| is_test_in(files, p) || test_file_in(sg.as_deref(), p);
    let inline_of = |p: &str| inline_in(sg.as_deref(), p);

    // One section per changed or added symbol, then per file changed outside its symbols.
    let mut texts = Texts {
        reader: Some(reader),
        by_file: HashMap::new(),
    };
    let mut symbol_sections: Vec<Section> = Vec::new();
    if let Some(g) = &sg {
        for t in &touched {
            let mut s = node_section(
                checkout,
                files,
                graph,
                g,
                (&is_test, &inline_of),
                g.symbol_node(t.at, t.k),
                &mut texts,
            )?;
            s.count = format!("{}, {}", if t.added { "added" } else { "changed" }, s.count);
            symbol_sections.push(s);
        }
    }
    let head = |p: &str| file_head(repo, p);
    let mut file_sections: Vec<Section> = Vec::new();
    for &p in &outside {
        let inline = inline_of(p);
        file_sections.push(section(
            head(p),
            p,
            graph.importers(p),
            files,
            graph,
            (&is_test, &inline_of),
            inline,
        ));
    }
    // A deleted file: the files whose imports named it, which will now break, and its tests.
    let mut gone = importers_of_gone(store, checkout, files, &deleted)?;
    for &p in &deleted {
        let direct = gone.remove(p).unwrap_or_default();
        let mut s = section(
            head(p),
            p,
            direct,
            files,
            graph,
            (&is_test, &inline_of),
            false,
        );
        s.count = format!("deleted, {}", s.count);
        file_sections.push(s);
    }
    file_sections.sort_by_key(|s| std::cmp::Reverse(s.list.len()));

    // Tests: the changed test files, then each section's, without repeats.
    let mut seen: HashSet<&str> = HashSet::new();
    let mut tests: Vec<(String, &'static str)> = Vec::new();
    for &p in &changed_tests {
        if runnable(p, files) && seen.insert(p) {
            tests.push((p.to_string(), "changed"));
        }
    }
    for s in in_order(&symbol_sections, &file_sections) {
        for (p, why) in &s.tests {
            if seen.insert(p.as_str()) {
                tests.push((p.clone(), why));
            }
        }
    }
    let paths: Vec<&str> = tests.iter().map(|t| t.0.as_str()).collect();
    let run = run_line(checkout, repo, &paths, files);
    Ok(Found {
        changes,
        touched,
        removed,
        other,
        symbol_sections,
        file_sections,
        tests,
        run,
        unread: unread_paths,
        sure,
        sg,
    })
}

/// The text of `impact --changed` for what `find` found against `against`, cut to `budget`.
fn text(found: &Found, budget: usize, against: &str) -> String {
    let sections = in_order(&found.symbol_sections, &found.file_sections);
    let removed: Vec<String> = found
        .removed
        .iter()
        .map(|(path, s)| format!("{} ({path})", label(&s.name, s.parent.as_deref())))
        .collect();
    let added = found.touched.iter().filter(|t| t.added).count();
    let modified = found.touched.len() - added;
    let n = found.changes.len();
    let first = format!(
        "{n} file{} changed against {against}: {modified} symbol{} changed, {added} added, {} removed",
        if n == 1 { "" } else { "s" },
        if modified == 1 { "" } else { "s" },
        removed.len()
    );
    let mut tail = if found.tests.is_empty() {
        vec!["no test covers the change".to_string()]
    } else {
        tests_block(&found.tests)
    };
    tail.extend(found.run.clone());

    // The first line and the tests are kept; the sections, then the removed and other lines,
    // share what the budget leaves, in that order. The room each cut needs for its `… N more`
    // is set aside first, so the answer stays within the budget.
    let fixed: usize = std::iter::once(&first)
        .chain(&tail)
        .map(|l| l.len() + 1)
        .sum();
    let cut = |n: usize| format!("… {n} more changed symbols and files");
    let cut_room = if sections.is_empty() {
        0
    } else {
        cut(sections.len()).len() + 1
    };
    let lines: Vec<(&str, &Vec<String>)> =
        [("removed:", &removed), ("not TS/JS code:", &found.other)]
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .collect();
    let least = |label: &str, n: usize| format!("{label} … {n} more").len() + 1;
    let set_aside = cut_room
        + lines
            .iter()
            .map(|(label, items)| least(label, items.len()))
            .sum::<usize>();
    let mut room = (budget * 4).saturating_sub(fixed + set_aside);
    let mut out = vec![first];
    let mut was_cut = false;
    for (at, s) in sections.iter().enumerate() {
        let unit = format!("{}\n{}", s.head, s.count);
        if unit.len() + 1 + marker(s.list.len()) > room {
            out.push(cut(sections.len() - at));
            was_cut = true;
            break;
        }
        room -= unit.len() + 1;
        out.push(unit);
        push_cut(&mut out, &s.list, &mut room);
    }
    if !was_cut {
        room += cut_room;
    }
    for (label, items) in lines {
        let total = room + least(label, items.len());
        let mut line_room = total - label.len() - 1;
        let line = joined(label, items, &mut line_room);
        room = total.saturating_sub(line.len() + 1);
        out.push(line);
    }
    out.extend(tail);
    out.join("\n")
}
