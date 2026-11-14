//! `locate`: ranked pointers for a query, from one worktree's effective view, under a budget.

use crate::budget::cut;
use crate::git::{Checkout, Reader, SharedReader};
use crate::modules::Module;
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSymbol};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Code,
    Tests,
    Docs,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    pub text: String,
    #[serde(default)]
    pub kind: Option<Kind>,
    #[serde(default)]
    pub module: Option<String>,
    #[serde(default)]
    pub budget: Option<usize>,
}

/// Blobs read for the text stage.
const TEXT_BLOBS: usize = 30;
/// Pointers one file may get from the text stage.
const TEXT_PER_FILE: usize = 3;
/// Longest matching line shown in a text hit, in characters.
const LINE_CHARS: usize = 160;

struct Hit {
    stage1: bool,
    score: i32,
    exported: bool,
    file: usize,
    start: usize,
    end: usize,
    body: String,
    /// The hit's own text, lower case, besides its path; used to count the terms it covers.
    own: String,
    covered: usize,
}

/// The worktree's row id, or an error saying it was never indexed.
pub(crate) fn worktree(store: &Store, checkout: &Checkout) -> Result<i64> {
    store
        .worktree_id(&checkout.root)?
        .ok_or_else(|| anyhow!("{} was never indexed; run `beacon index`", checkout.root))
}

/// The file's text as indexed; `None` if an overlay file changed since the last refresh.
pub(crate) fn file_text(reader: &Reader, f: &File) -> Result<Option<String>> {
    let bytes = if f.overlay {
        match reader.worktree_file(&f.path)? {
            Some((bytes, hash)) if hash == f.hash => bytes,
            _ => return Ok(None),
        }
    } else {
        reader.blob(&f.hash)?
    };
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What the profile and the modules make of one query.
pub(crate) struct Scope {
    /// The query's terms: whitespace-separated, at least 2 characters, lower case.
    pub terms: Vec<String>,
    pub budget: usize,
    /// The indexed files of the asked kind that the query may return.
    pub files: Vec<File>,
    /// Per file: whether it is inside a module the query picked.
    pub picked: Vec<bool>,
    /// `modules: a, b` when the query picked modules, else empty.
    pub head: String,
}

/// Score added to a hit inside a picked module.
pub(crate) const PICKED_BONUS: i32 = 30;
/// Most module names shown in the `modules:` line.
const HEAD_MODULES: usize = 5;

/// The files a query of `kind` (`code`, `test` or `docs`) may return: indexed, not excluded by
/// the profile and, with `--module`, inside that module. Without `--module`, the modules the
/// query picks.
pub(crate) fn scope(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    kind: &str,
) -> Result<Scope> {
    let terms: Vec<String> = q
        .text
        .split_whitespace()
        .filter(|t| t.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect();
    if let Some(name) = &q.module {
        if repo.modules.is_empty() {
            return Err(repo.no_modules());
        }
        if !repo.modules.iter().any(|m| m.name == *name) {
            let names: Vec<&str> = repo.modules.iter().map(|m| m.name.as_str()).collect();
            bail!("no module named {name}; modules: {}", names.join(", "));
        }
    }
    let mut lap = crate::trace::Lap::start();
    let all = store::files_shared(store, worktree(store, checkout)?)?;
    crate::trace::add("view_files", all.len());
    lap.lap("files");
    let files: Vec<File> = all
        .iter()
        .filter(|f| f.kind == kind && f.indexed && !repo.hidden(&f.path))
        .filter(|f| {
            q.module
                .as_ref()
                .is_none_or(|name| repo.module_of(&f.path).is_some_and(|m| m.name == *name))
        })
        .cloned()
        .collect();
    let chosen: Vec<&Module> = if q.module.is_none() {
        repo.modules.iter().filter(|m| picks(m, &terms)).collect()
    } else {
        Vec::new()
    };
    let picked = files
        .iter()
        .map(|f| {
            repo.module_of(&f.path)
                .is_some_and(|m| chosen.iter().any(|c| c.name == m.name))
        })
        .collect();
    let head = if chosen.is_empty() {
        String::new()
    } else {
        let names: Vec<&str> = chosen
            .iter()
            .take(HEAD_MODULES)
            .map(|m| m.name.as_str())
            .collect();
        format!("modules: {}", names.join(", "))
    };
    lap.lap("scope");
    Ok(Scope {
        terms,
        budget: q.budget.unwrap_or(repo.budget()),
        files,
        picked,
        head,
    })
}

/// Whether the query picks the module: its name, lower case without `_`, `-` and spaces,
/// equals one term or several consecutive terms joined; or every term is in its name or
/// summary.
fn picks(m: &Module, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let squash = |s: &str| -> String {
        s.to_lowercase()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .collect()
    };
    let name = squash(&m.name);
    for i in 0..terms.len() {
        let mut joined = String::new();
        for t in &terms[i..] {
            joined.push_str(&squash(t));
            if joined == name {
                return true;
            }
        }
    }
    let hay = format!(
        "{} {}",
        m.name.to_lowercase(),
        m.summary.as_deref().unwrap_or("").to_lowercase()
    );
    terms.iter().all(|t| hay.contains(t.as_str()))
}

pub fn locate(store: &Store, checkout: &Checkout, repo: &Repo, q: &Query) -> Result<String> {
    let want = match q.kind.unwrap_or_default() {
        Kind::Code => "code",
        Kind::Tests => "test",
        Kind::Docs => return crate::docs::locate(store, checkout, repo, q),
    };
    let Scope {
        terms,
        budget,
        files,
        picked,
        head,
    } = scope(store, checkout, repo, q, want)?;
    let mut lap = crate::trace::Lap::start();
    let whole = q.text.trim();
    let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    let mut hits = Vec::new();
    let mut rows = 0;
    let blobs: Vec<i64> = by_blob.keys().copied().collect();

    // Stages 1 and 2: symbol names.
    let mut seen = HashSet::new();
    let mut lookups: Vec<&str> = terms.iter().map(String::as_str).collect();
    if !whole.is_empty() && !whole.contains(char::is_whitespace) {
        lookups.push(whole);
    }
    for text in lookups {
        let found = store::symbols_named_like_in(store, &blobs, text)?;
        rows += found.len();
        for s in found {
            let Some(at) = by_blob.get(&s.blob_id) else {
                continue;
            };
            if !seen.insert((s.blob_id, s.start, s.name.clone(), s.parent.clone())) {
                continue;
            }
            let Some((stage1, score)) = name_score(&s, whole, &terms) else {
                continue;
            };
            for &file in at {
                hits.push(symbol_hit(&s, file, stage1, score));
            }
        }
    }

    crate::trace::add("symbol_rows", rows);
    lap.lap("symbols");

    // Stage 3: text.
    let long: Vec<String> = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .cloned()
        .collect();
    if !long.is_empty() {
        let all = store::blobs_containing(store, &long)?;
        crate::trace::add("fts_rows", all.len());
        let blobs: Vec<i64> = all
            .into_iter()
            .filter(|b| by_blob.contains_key(b))
            .take(TEXT_BLOBS)
            .collect();
        lap.lap("fts");
        crate::trace::add("text_files", blobs.len());
        if !blobs.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            lap.lap("text_open");
            for blob in blobs {
                let at = &by_blob[&blob];
                let Some(text) = file_text(&reader, &files[at[0]])? else {
                    continue;
                };
                let found = text_hits(&text, &store::symbols_of(store, blob)?, &long);
                for &file in at {
                    hits.extend(
                        found
                            .iter()
                            .map(|(score, exported, start, end, body, own)| Hit {
                                stage1: false,
                                score: *score,
                                exported: *exported,
                                file,
                                start: *start,
                                end: *end,
                                body: body.clone(),
                                own: own.clone(),
                                covered: 0,
                            }),
                    );
                }
            }
        }
    }

    lap.lap("text");

    // Stage 4: paths; a file whose name's stem is the query or a term scores higher.
    let whole_lower = whole.to_lowercase();
    for (file, f) in files.iter().enumerate() {
        let path = f.path.to_lowercase();
        if terms.iter().any(|t| path.contains(t.as_str())) {
            let name = path.rsplit('/').next().unwrap_or(&path);
            let stem = name.split('.').next().unwrap_or(name);
            let named = stem == whole_lower || terms.iter().any(|t| t == stem);
            hits.push(Hit {
                stage1: false,
                score: if named { 70 } else { 20 },
                exported: false,
                file,
                start: 1,
                end: f.lines.max(1),
                body: "file".to_string(),
                own: String::new(),
                covered: 0,
            });
        }
    }

    for h in &mut hits {
        let path = files[h.file].path.to_lowercase();
        if terms.iter().any(|t| path.contains(t.as_str())) {
            h.score += 8;
        }
        if picked[h.file] {
            h.score += PICKED_BONUS;
        }
        if terms.len() >= 2 {
            let distinct: HashSet<&String> = terms
                .iter()
                .filter(|t| h.own.contains(t.as_str()) || path.contains(t.as_str()))
                .collect();
            h.covered = distinct.len();
        }
    }
    hits.sort_by(|a, b| {
        let (fa, fb) = (&files[a.file], &files[b.file]);
        let key = |h: &Hit| (Reverse(h.stage1), Reverse(h.covered), Reverse(h.score));
        (key(a), Reverse(a.exported))
            .cmp(&(key(b), Reverse(b.exported)))
            .then((fa.kind != "code").cmp(&(fb.kind != "code")))
            .then(fa.path.len().cmp(&fb.path.len()))
            .then(fa.path.cmp(&fb.path))
            .then(a.start.cmp(&b.start))
    });
    let mut kept = HashSet::new();
    hits.retain(|h| kept.insert((h.file, h.start)));
    crate::trace::add("hits", hits.len());
    lap.lap("score");

    if hits.is_empty() {
        return Ok(format!("nothing found for \"{whole}\""));
    }
    let lines = hits.iter().map(|h| {
        let f = &files[h.file];
        pointer::format(&f.path, h.start, h.end, &h.body, &f.hash)
    });
    let out = cut(&head, lines, budget);
    lap.lap("format");
    Ok(out)
}

/// Whether the symbol is a stage-1 hit, and its score; `None` when its name matches nothing.
fn name_score(s: &StoredSymbol, whole: &str, terms: &[String]) -> Option<(bool, i32)> {
    if s.name == whole {
        return Some((true, 100));
    }
    let name = s.name.to_lowercase();
    if name == whole.to_lowercase() {
        return Some((true, 90));
    }
    let (best, base) = terms
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let score = if name == *t {
                80
            } else if name.starts_with(t.as_str()) {
                60
            } else if name.contains(t.as_str()) {
                45
            } else {
                0
            };
            (i, score)
        })
        .max_by_key(|&(i, score)| (score, Reverse(i)))?;
    if base == 0 {
        return None;
    }
    let hay = format!(
        "{name} {} {}",
        s.signature.to_lowercase(),
        s.doc.as_deref().unwrap_or("").to_lowercase()
    );
    let further = terms
        .iter()
        .enumerate()
        .filter(|&(i, t)| i != best && hay.contains(t.as_str()))
        .count() as i32;
    Some((false, base + 10 * further))
}

fn symbol_hit(s: &StoredSymbol, file: usize, stage1: bool, score: i32) -> Hit {
    Hit {
        stage1,
        score,
        exported: s.exported,
        file,
        start: s.start,
        end: s.end,
        body: pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref()),
        own: own_text(s),
        covered: 0,
    }
}

/// A symbol's name, parent, signature and doc, lower case.
fn own_text(s: &StoredSymbol) -> String {
    format!(
        "{} {} {} {}",
        s.name,
        s.parent.as_deref().unwrap_or(""),
        s.signature,
        s.doc.as_deref().unwrap_or("")
    )
    .to_lowercase()
}

/// The text stage for one file: (score, exported, start, end, body, own text), at most three,
/// best first.
fn text_hits(
    text: &str,
    symbols: &[StoredSymbol],
    terms: &[String],
) -> Vec<(i32, bool, usize, usize, String, String)> {
    let mut in_symbol: HashMap<usize, usize> = HashMap::new();
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_lowercase();
        if !terms.iter().any(|t| lower.contains(t.as_str())) {
            continue;
        }
        let n = i + 1;
        let smallest = symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.start <= n && n <= s.end)
            .min_by_key(|(_, s)| (s.end - s.start, Reverse(s.start)))
            .map(|(k, _)| k);
        match smallest {
            Some(k) => *in_symbol.entry(k).or_default() += 1,
            None => {
                let shown: String = line.trim().chars().take(LINE_CHARS).collect();
                let own = shown.to_lowercase();
                out.push((25, false, n, n, shown, own));
            }
        }
    }
    for (k, count) in in_symbol {
        let s = &symbols[k];
        let score = 35 + (3 * (count as i32 - 1)).min(15);
        let body =
            pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref());
        out.push((score, s.exported, s.start, s.end, body, own_text(s)));
    }
    out.sort_by_key(|h| (Reverse(h.0), h.2));
    out.truncate(TEXT_PER_FILE);
    out
}
