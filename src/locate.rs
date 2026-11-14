//! `locate`: ranked pointers for a query, from one worktree's effective view, under a budget.

use crate::budget::{DEFAULT_BUDGET, tokens};
use crate::git::{Checkout, Reader, SharedReader};
use crate::pointer;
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

pub fn locate(store: &Store, checkout: &Checkout, q: &Query) -> Result<String> {
    if q.module.is_some() {
        bail!("this repo has no modules yet (they come with a profile)");
    }
    let want = match q.kind.unwrap_or_default() {
        Kind::Code => "code",
        Kind::Tests => "test",
        Kind::Docs => return Ok("docs are not indexed yet".to_string()),
    };
    let budget = q.budget.unwrap_or(DEFAULT_BUDGET);
    let whole = q.text.trim();
    let terms: Vec<String> = whole
        .split_whitespace()
        .filter(|t| t.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect();

    let files: Vec<File> = store::files(store, worktree(store, checkout)?)?
        .into_iter()
        .filter(|f| f.kind == want && f.indexed)
        .collect();
    let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    let mut hits = Vec::new();

    // Stages 1 and 2: symbol names.
    let mut seen = HashSet::new();
    let mut lookups: Vec<&str> = terms.iter().map(String::as_str).collect();
    if !whole.is_empty() && !whole.contains(char::is_whitespace) {
        lookups.push(whole);
    }
    for text in lookups {
        for s in store::symbols_named_like(store, text)? {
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

    // Stage 3: text.
    let long: Vec<String> = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .cloned()
        .collect();
    if !long.is_empty() {
        let blobs: Vec<i64> = store::blobs_containing(store, &long)?
            .into_iter()
            .filter(|b| by_blob.contains_key(b))
            .take(TEXT_BLOBS)
            .collect();
        if !blobs.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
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

    if hits.is_empty() {
        return Ok(format!("nothing found for \"{whole}\""));
    }
    let mut out = String::new();
    let mut shown = 0;
    for h in &hits {
        let f = &files[h.file];
        let line = pointer::format(&f.path, h.start, h.end, &h.body, &f.hash);
        let next = if out.is_empty() {
            line
        } else {
            format!("{out}\n{line}")
        };
        if shown > 0 && tokens(&next) > budget {
            break;
        }
        out = next;
        shown += 1;
    }
    if shown < hits.len() {
        out.push_str(&format!(
            "\n… {} more left out (budget {budget})",
            hits.len() - shown
        ));
    }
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
