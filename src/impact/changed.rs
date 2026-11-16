//! `impact --changed`: the symbols the working tree changed against `HEAD`, who uses them, and
//! the tests to run. See docs/decisions/0032-impact-of-the-uncommitted-change.md.

use super::{Graph, MAX_TESTS, Section, Texts, importers_of_gone, node_section, section};
use crate::git::{self, Checkout, Hash, SharedReader};
use crate::index::{Extractor, MAX_SIZE};
use crate::locate::{file_text, worktree};
use crate::profile::Repo;
use crate::store::{self, File, Store};
use crate::symgraph::SymbolGraph;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The extensions whose files have symbols compared.
const TS_JS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

fn is_ts_js(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, n)| n);
    name.rsplit_once('.')
        .is_some_and(|(_, e)| TS_JS.contains(&e.to_ascii_lowercase().as_str()))
}

/// A symbol's lines of `text`, 1-based and inclusive.
fn lines_of(text: &str, start: usize, end: usize) -> impl Iterator<Item = &str> {
    text.lines()
        .skip(start.saturating_sub(1))
        .take((end + 1).saturating_sub(start))
}

/// A container's own lines of `text` (`start..=end`, 1-based) outside its members' line
/// ranges, blank lines left out, so a member added or removed does not change them.
fn own_lines<'t>(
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

/// `Class.name` for a method, else the name.
fn label(name: &str, parent: Option<&str>) -> String {
    match parent {
        Some(p) => format!("{p}.{name}"),
        None => name.to_string(),
    }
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

pub(super) fn changed(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graph: &Graph,
    symbols: &mut dyn FnMut() -> Result<Arc<SymbolGraph>>,
    budget: usize,
) -> Result<String> {
    let files = store::files_shared(store, worktree(store, checkout)?)?;
    let head = git::head_files(checkout)?;
    let changes = against_head(&head, &files);
    if changes.is_empty() {
        return Ok("nothing changed against HEAD".to_string());
    }

    let file = |p: &str| {
        files
            .binary_search_by(|f| f.path.as_str().cmp(p))
            .ok()
            .map(|i| &files[i])
    };
    let is_test = |p: &str| file(p).is_some_and(|f| f.kind == "test");
    let shared = SharedReader::open(checkout)?;
    let reader = shared.reader();
    let mut extractor = Extractor::default();
    let mut sg: Option<Arc<SymbolGraph>> = None;
    // (file of the symbol graph, symbol, added)
    let mut touched: Vec<(usize, usize, bool)> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut outside: Vec<&str> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    let mut changed_tests: Vec<&str> = Vec::new();
    let mut deleted: Vec<&str> = Vec::new();
    for &(path, before, now) in &changes {
        let kind = now.map_or_else(|| store::kind_name(path), |f| f.kind.clone());
        if now.is_some() && kind == "test" {
            changed_tests.push(path);
        }
        if !(is_ts_js(path) && (kind == "code" || kind == "test")) {
            other.push(path.to_string());
            continue;
        }
        // A deleted file gets what imported it and its tests, below.
        if now.is_none() && kind != "test" {
            deleted.push(path);
        }
        // No symbols compared when nothing of its content may be read (`never_index`), when it
        // is not indexed now (too large, or still pending), or when its `HEAD` content is over
        // the indexer's limit: it is answered as a file.
        let unread = repo.never_indexed(path)
            || now.is_some_and(|f| !f.indexed)
            || before.is_some_and(|h| reader.blob_size(h).is_ok_and(|n| n > MAX_SIZE as u64));
        if unread {
            if now.is_some() && kind != "test" {
                outside.push(path);
            }
            continue;
        }
        // The symbols at `HEAD`, extracted now, with that text.
        let (old, old_text) = match before.map(|h| reader.blob(h)) {
            Some(Ok(bytes)) => (
                extractor.extract(path, &bytes).symbols,
                String::from_utf8_lossy(&bytes).into_owned(),
            ),
            _ => (Vec::new(), String::new()),
        };
        // The symbols stored for the view's content, with its text.
        let mut current: Option<(usize, Option<String>)> = None;
        if let Some(f) = now {
            if sg.is_none() {
                sg = Some(symbols()?);
            }
            let g = sg.as_ref().expect("built above");
            if let Some(at) = g.file_of(path) {
                current = Some((at, file_text(&reader, f).ok().flatten()));
            }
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
                        touched.push((*at, k, true));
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
                                    &old_text,
                                    o.start_line,
                                    o.end_line,
                                ))
                            } else {
                                own_lines(t, s.start, s.end, &new_members)
                                    == own_lines(&old_text, o.start_line, o.end_line, &old_members)
                            }
                        });
                        if !same {
                            touched.push((*at, k, false));
                            any = true;
                        }
                    }
                }
            }
        }
        let mut gone: Vec<usize> = by_key.into_values().flatten().collect();
        gone.sort_unstable();
        for &k in &gone {
            let s = &old[k];
            removed.push(format!("{} ({path})", label(&s.name, s.parent.as_deref())));
        }
        // A file none of whose symbols changed, or that lost one (what used it still imports
        // the file), is answered as a file too. A changed test file is in the tests already.
        if (!any || !gone.is_empty()) && now.is_some() && kind != "test" {
            outside.push(path);
        }
    }

    // One section per changed or added symbol, then per file changed outside its symbols.
    let mut texts = Texts::default();
    let mut symbol_sections: Vec<Section> = Vec::new();
    if let Some(g) = &sg {
        for &(at, k, added) in &touched {
            let mut s = node_section(
                checkout,
                &files,
                graph,
                g,
                &is_test,
                g.symbol_node(at, k),
                &mut texts,
            )?;
            s.count = format!("{}, {}", if added { "added" } else { "changed" }, s.count);
            symbol_sections.push(s);
        }
    }
    symbol_sections.sort_by_key(|s| std::cmp::Reverse(s.list.len()));
    let head = |p: &str| match repo.module_of(p) {
        Some(m) => format!("{p}  (module {})", m.name),
        None => p.to_string(),
    };
    let mut file_sections: Vec<Section> = outside
        .iter()
        .map(|&p| section(head(p), p, graph.importers(p), &files, graph, &is_test))
        .collect();
    // A deleted file: the files whose imports named it, which will now break, and its tests.
    let mut gone = importers_of_gone(store, checkout, &files, &deleted)?;
    for &p in &deleted {
        let direct = gone.remove(p).unwrap_or_default();
        let mut s = section(head(p), p, direct, &files, graph, &is_test);
        s.count = format!("deleted, {}", s.count);
        file_sections.push(s);
    }
    file_sections.sort_by_key(|s| std::cmp::Reverse(s.list.len()));
    let sections: Vec<Section> = symbol_sections.into_iter().chain(file_sections).collect();

    // Tests: the changed test files, then each section's, without repeats.
    let mut seen: HashSet<&str> = HashSet::new();
    let mut tests: Vec<(&str, &str)> = Vec::new();
    for &p in &changed_tests {
        if seen.insert(p) {
            tests.push((p, "changed"));
        }
    }
    for s in &sections {
        for (p, why) in &s.tests {
            if seen.insert(p.as_str()) {
                tests.push((p.as_str(), why));
            }
        }
    }

    let (added, modified) = touched.iter().fold(
        (0, 0),
        |(a, m), t| {
            if t.2 { (a + 1, m) } else { (a, m + 1) }
        },
    );
    let n = changes.len();
    let first = format!(
        "{n} file{} changed against HEAD: {modified} symbol{} changed, {added} added, {} removed",
        if n == 1 { "" } else { "s" },
        if modified == 1 { "" } else { "s" },
        removed.len()
    );
    let mut tail: Vec<String> = Vec::new();
    if tests.is_empty() {
        tail.push("no test covers the change".to_string());
    } else {
        tail.push(format!("tests to run ({}):", tests.len()));
        for (p, why) in tests.iter().take(MAX_TESTS) {
            tail.push(format!("  {p}  {why}"));
        }
        if tests.len() > MAX_TESTS {
            tail.push(format!("  … {} more", tests.len() - MAX_TESTS));
        }
    }
    let command = repo
        .profile
        .as_ref()
        .and_then(|l| l.profile.tests.command.as_deref());
    if let Some(cmd) = command
        && !tests.is_empty()
    {
        let chosen: Vec<&str> = tests.iter().take(MAX_TESTS).map(|t| t.0).collect();
        tail.push(format!(
            "run: {}",
            cmd.replace("{files}", &chosen.join(" "))
        ));
    }

    // The first line and the tests are kept; the sections, then the removed and other lines,
    // share what the budget leaves, in that order. The room each cut needs for its `… N more`
    // is set aside first, so the answer stays within the budget.
    let fixed: usize = std::iter::once(&first)
        .chain(&tail)
        .map(|l| l.len() + 1)
        .sum();
    let marker = |n: usize| {
        if n == 0 {
            0
        } else {
            format!("  … {n} more").len() + 1
        }
    };
    let cut = |n: usize| format!("… {n} more changed symbols and files");
    let cut_room = if sections.is_empty() {
        0
    } else {
        cut(sections.len()).len() + 1
    };
    let lines: Vec<(&str, &Vec<String>)> = [("removed:", &removed), ("not TS/JS code:", &other)]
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
        let mut shown = 0;
        for line in &s.list {
            let line = format!("  {line}");
            if line.len() + 1 + marker(s.list.len() - shown - 1) > room {
                break;
            }
            room -= line.len() + 1;
            out.push(line);
            shown += 1;
        }
        if shown < s.list.len() {
            room -= marker(s.list.len() - shown);
            out.push(format!("  … {} more", s.list.len() - shown));
        }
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
    Ok(out.join("\n"))
}
