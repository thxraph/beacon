//! `locate`: ranked pointers for a query, from one worktree's effective view, under a budget.

use crate::budget::cut;
use crate::git::{Checkout, Reader};
use crate::modules::Module;
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSymbol};
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::cmp::{Ordering, Reverse};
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
    /// The largest budget, after the default is worked out (MCP calls; decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
}

/// Pointers (or docs sections) one file may get from the text stage.
pub(crate) const TEXT_PER_FILE: usize = 3;
/// Longest matching line shown in a text hit, in characters.
const LINE_CHARS: usize = 160;
/// Longest symbol, in lines, whose body counts toward the terms it covers.
const SHORT_LINES: usize = 40;

#[derive(Clone)]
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
    file_text_in(reader, &mut None, f)
}

/// Like [`file_text`], for reading many: `worktree` keeps what an overlay file is read through
/// (the git index and the filters) for the next one, opened on first need.
pub(crate) fn file_text_in<'r>(
    reader: &'r Reader,
    worktree: &mut Option<crate::git::WorktreeFiles<'r>>,
    f: &File,
) -> Result<Option<String>> {
    let bytes = if f.overlay {
        let files = match worktree {
            Some(w) => w,
            None => worktree.insert(reader.worktree_files()?),
        };
        match files.file(&f.path)? {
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
    /// The query's terms (`terms_of`).
    pub terms: Vec<String>,
    pub budget: usize,
    /// The indexed files of the asked kind that the query may return.
    pub files: Vec<File>,
    /// Per blob of `files`: the indices of the files holding it.
    pub by_blob: HashMap<i64, Vec<usize>>,
    /// The terms of 3 or more characters, which the text stage looks for.
    pub long: Vec<String>,
    /// Per file: whether it is inside a module the query picked.
    pub picked: Vec<bool>,
    /// What became of a `module` that names no module (decision 0045), else empty.
    pub note: String,
    /// `note`, then `modules: a, b` when the query picked modules, one per line; else empty.
    pub head: String,
}

/// The files a `module` restricts a query to.
enum Within {
    All,
    Module(String),
    Folder(String),
}

/// Most module names shown when a query is answered for the whole repo.
const NOTE_MODULES: usize = 10;

/// What `module` restricts the query to, and the line saying what was made of a name that is
/// no module: a folder of the view, else the one module named close to it, else the whole repo
/// (decision 0045).
fn within(repo: &Repo, all: &[File], name: &str) -> (Within, String) {
    if repo.modules.iter().any(|m| m.name == name) {
        return (Within::Module(name.to_string()), String::new());
    }
    let missing = if repo.modules.is_empty() {
        format!("{:#}", repo.no_modules())
    } else {
        format!("no module named {name}")
    };
    // A module's member folder is that module, as `pack` reads it: its other folders and test
    // files belong to it too (seventh audit L6).
    let dir = crate::modules::folder(name);
    if let Some(m) = dir
        .as_deref()
        .and_then(|d| crate::modules::with_folder(&repo.modules, d))
    {
        let note = format!("{missing}; answered for the module {}", m.name);
        return (Within::Module(m.name.clone()), note);
    }
    if let Some(dir) = dir
        && all.iter().any(|f| crate::modules::under(&f.path, &dir))
    {
        let note = format!("{missing}; answered for the folder {dir}");
        return (Within::Folder(dir), note);
    }
    if let Some(m) = crate::modules::close(&repo.modules, name) {
        let note = format!("{missing}; answered for the module {}", m.name);
        return (Within::Module(m.name.clone()), note);
    }
    if repo.modules.is_empty() {
        return (
            Within::All,
            format!("{missing}; answered for the whole repo"),
        );
    }
    let mut names: Vec<&str> = repo
        .modules
        .iter()
        .take(NOTE_MODULES)
        .map(|m| m.name.as_str())
        .collect();
    if repo.modules.len() > NOTE_MODULES {
        names.push("…");
    }
    let note = format!(
        "{missing}; answered for the whole repo (modules: {})",
        names.join(", ")
    );
    (Within::All, note)
}

/// `answer`, after the line `note` when there is one.
pub(crate) fn noted(note: &str, answer: String) -> String {
    if note.is_empty() {
        answer
    } else {
        format!("{note}\n{answer}")
    }
}

/// Score added to a hit inside a picked module.
pub(crate) const PICKED_BONUS: i32 = 30;
/// Most module names shown in the `modules:` line.
const HEAD_MODULES: usize = 5;

/// The files a query of `kind` (`code`, `test` or `docs`) may return: indexed, not excluded by
/// the profile and, with `--module`, inside that module (or what [`within`] makes of a name
/// that is no module). Otherwise, the modules the query picks.
pub(crate) fn scope(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    kind: &str,
) -> Result<Scope> {
    let terms = terms_of(&q.text);
    let mut lap = crate::trace::Lap::start();
    let all = store::files_shared(store, worktree(store, checkout)?)?;
    crate::trace::add("view_files", all.len());
    lap.lap("files");
    let (within, note) = match &q.module {
        Some(name) => within(repo, &all, name),
        None => (Within::All, String::new()),
    };
    let files: Vec<File> = all
        .iter()
        .filter(|f| visible(f, repo, kind))
        .filter(|f| match &within {
            Within::All => true,
            Within::Module(name) => repo.module_of(&f.path).is_some_and(|m| m.name == *name),
            Within::Folder(dir) => crate::modules::under(&f.path, dir),
        })
        .cloned()
        .collect();
    let chosen: Vec<&Module> = if matches!(within, Within::All) {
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
        note.clone()
    } else {
        let names: Vec<&str> = chosen
            .iter()
            .take(HEAD_MODULES)
            .map(|m| m.name.as_str())
            .collect();
        noted(&note, format!("modules: {}", names.join(", ")))
    };
    let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    let long = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .cloned()
        .collect();
    lap.lap("scope");
    Ok(Scope {
        terms,
        budget: crate::budget::capped(q.budget.unwrap_or(repo.budget()), q.cap),
        files,
        by_blob,
        long,
        picked,
        note,
        head,
    })
}

/// Whether `locate` may return the file for a query of `kind`: of that kind, indexed and not
/// hidden by the profile.
pub(crate) fn visible(f: &File, repo: &Repo, kind: &str) -> bool {
    f.kind == kind && f.indexed && !repo.hidden(&f.path)
}

/// What the place of a hit adds to its score: 8 when its path (lower-cased) holds a term, and
/// [`PICKED_BONUS`] inside a module the query picked.
pub(crate) fn place_bonus(path: &str, terms: &[String], picked: bool) -> i32 {
    let mut score = 0;
    if terms.iter().any(|t| path.contains(t.as_str())) {
        score += 8;
    }
    if picked {
        score += PICKED_BONUS;
    }
    score
}

/// How two hits of equal stage and coverage are ordered: higher score, exported, a code file,
/// shorter path, path, earlier line.
pub(crate) fn by_rank(a: (i32, bool, &File, usize), b: (i32, bool, &File, usize)) -> Ordering {
    let ((sa, ea, fa, la), (sb, eb, fb, lb)) = (a, b);
    (Reverse(sa), Reverse(ea))
        .cmp(&(Reverse(sb), Reverse(eb)))
        .then((fa.kind != "code").cmp(&(fb.kind != "code")))
        .then(fa.path.len().cmp(&fb.path.len()))
        .then(fa.path.cmp(&fb.path))
        .then(la.cmp(&lb))
}

/// English question and function words left out of a query's terms when another term remains.
/// `get`, `gets`, `is` and `in` are not here: they start identifiers (`getUser`, `isArchived`,
/// `inProgress`) that queries such as `get user` must still find.
const STOP_WORDS: &[&str] = &[
    "where", "what", "which", "who", "how", "why", "when", "are", "was", "does", "do", "the", "an",
    "of", "on", "to", "for", "and", "or", "with", "that", "this", "it", "be",
];

/// Question words: when the query starts with one, `is` and `in` are dropped too.
const QUESTION_WORDS: &[&str] = &["where", "what", "which", "who", "how", "why", "when"];

/// The query as stage 1 compares it besides as typed: a one-word query with its ends cleaned
/// (`budgetStop?`), else the query itself.
pub(crate) fn one_word(whole: &str) -> &str {
    if whole.contains(char::is_whitespace) {
        whole
    } else {
        bare(whole)
    }
}

/// A word with its ends cleaned: characters other than letters, digits, `_` and `$` stripped
/// from both ends, then a possessive `'s` or `’s`. Characters inside the word stay.
fn bare(word: &str) -> &str {
    let keep = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let w = word.trim_matches(|c: char| !keep(c));
    w.strip_suffix("'s")
        .or_else(|| w.strip_suffix("’s"))
        .unwrap_or(w)
        .trim_end_matches(|c: char| !keep(c))
}

/// A query's terms: whitespace-separated words with their ends cleaned (`bare`), at least 2
/// characters, lower case, without the stop words (and, in a question, `is` and `in`) unless
/// only such words are left.
pub(crate) fn terms_of(text: &str) -> Vec<String> {
    let all: Vec<String> = text
        .split_whitespace()
        .map(|w| bare(w).to_lowercase())
        .filter(|t| t.chars().count() >= 2)
        .collect();
    let question = all
        .first()
        .is_some_and(|t| QUESTION_WORDS.contains(&t.as_str()));
    let kept: Vec<String> = all
        .iter()
        .filter(|t| {
            !STOP_WORDS.contains(&t.as_str()) && !(question && matches!(t.as_str(), "is" | "in"))
        })
        .cloned()
        .collect();
    if kept.is_empty() { all } else { kept }
}

/// Whether the query picks the module: its name, lower case without `_`, `-` and spaces,
/// equals one term or several consecutive terms joined; or every term is in its name or
/// summary.
pub(crate) fn picks(m: &Module, terms: &[String]) -> bool {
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
        by_blob,
        long,
        picked,
        note,
        head,
    } = scope(store, checkout, repo, q, want)?;
    let mut lap = crate::trace::Lap::start();
    let whole = q.text.trim();
    let one = one_word(whole);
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
            let Some((stage1, score)) = name_score(&s, whole, one, &terms) else {
                continue;
            };
            for &file in at {
                hits.push(symbol_hit(&s, file, stage1, score));
            }
        }
    }

    crate::trace::add("symbol_rows", rows);
    lap.lap("symbols");

    // Stage 3: text. A short symbol in a file read here also covers the terms on its own lines.
    let mut body: HashMap<(i64, usize, usize), u64> = HashMap::new();
    if !long.is_empty() {
        let blobs = crate::fulltext::best(store, checkout, &files, &by_blob, &long)?;
        lap.lap("fulltext");
        crate::trace::add("text_files", blobs.len());
        for (blob, text) in blobs {
            let symbols = store::symbols_of(store, blob)?;
            let masks = line_masks(&text, &terms);
            let at = &by_blob[&blob];
            let path = files[at[0]].path.to_lowercase();
            let (found, inside) = text_hits(&text, &symbols, &masks, &terms, &path);
            body.extend(inside.into_iter().map(|(s, e, m)| ((blob, s, e), m)));
            for &file in at {
                hits.extend(found.iter().map(|h| Hit { file, ..h.clone() }));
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
        h.score += place_bonus(&path, &terms, picked[h.file]);
        if terms.len() >= 2 {
            let inside = body
                .get(&(files[h.file].blob_id, h.start, h.end))
                .copied()
                .unwrap_or(0);
            h.covered = coverage(&terms, &h.own, &path, inside);
        }
    }
    hits.sort_by(|a, b| {
        let key = |h: &Hit| (Reverse(h.stage1), Reverse(h.covered));
        let rank = |h: &Hit| (h.score, h.exported, &files[h.file], h.start);
        key(a).cmp(&key(b)).then(by_rank(rank(a), rank(b)))
    });
    let mut kept = HashSet::new();
    hits.retain(|h| kept.insert((h.file, h.start)));
    crate::trace::add("hits", hits.len());
    lap.lap("score");

    if hits.is_empty() {
        return Ok(noted(&note, format!("nothing found for \"{whole}\"")));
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
fn name_score(s: &StoredSymbol, whole: &str, one: &str, terms: &[String]) -> Option<(bool, i32)> {
    if s.name == whole || s.name == one {
        return Some((true, 100));
    }
    let name = s.name.to_lowercase();
    if name == whole.to_lowercase() || name == one.to_lowercase() {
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

/// Per line of `text`: bit `i` set when `terms[i]` (3+ characters, among the first 64) is on it.
fn line_masks(text: &str, terms: &[String]) -> Vec<u64> {
    text.lines()
        .map(|line| {
            let lower = line.to_lowercase();
            terms
                .iter()
                .take(64)
                .enumerate()
                .filter(|(_, t)| t.chars().count() >= 3 && lower.contains(t.as_str()))
                .fold(0, |m, (i, _)| m | 1 << i)
        })
        .collect()
}

/// Whether a symbol's body counts toward the terms it covers: at most `SHORT_LINES` lines, and
/// not a `const` or `static` holding a value (its body is a list of rows that each say something
/// else).
fn body_counts(s: &StoredSymbol) -> bool {
    s.end - s.start < SHORT_LINES && s.kind != "const" && s.kind != "static"
}

/// How many distinct terms are in `own`, in `path` or (by index) in the `inside` mask; the mask
/// counts only when `own` or `path` holds a term already.
fn coverage(terms: &[String], own: &str, path: &str, inside: u64) -> usize {
    let anchored = terms
        .iter()
        .any(|t| own.contains(t.as_str()) || path.contains(t.as_str()));
    let inside = if anchored { inside } else { 0 };
    let distinct: HashSet<&String> = terms
        .iter()
        .enumerate()
        .filter(|&(i, t)| {
            own.contains(t.as_str())
                || path.contains(t.as_str())
                || (i < 64 && inside & 1 << i != 0)
        })
        .map(|(_, t)| t)
        .collect();
    distinct.len()
}

/// The text stage for one file: at most three hits, best first, and with two or more terms the
/// body of each symbol whose body counts: (start, end, terms on its own lines). A matching line
/// belongs to the smallest symbol around it. With two or more terms, a hit covering more of them
/// (in its own text, or in its body) comes first.
fn text_hits(
    text: &str,
    symbols: &[StoredSymbol],
    masks: &[u64],
    terms: &[String],
    path: &str,
) -> (Vec<Hit>, Vec<(usize, usize, u64)>) {
    let by_cover = terms.len() >= 2;
    let mut in_symbol: HashMap<usize, (usize, u64)> = HashMap::new();
    let mut out = Vec::new();
    for ((i, line), &mask) in text.lines().enumerate().zip(masks) {
        if mask == 0 {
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
            Some(k) => {
                let e = in_symbol.entry(k).or_default();
                *e = (e.0 + 1, e.1 | mask);
            }
            None => {
                let shown: String = line.trim().chars().take(LINE_CHARS).collect();
                let own = shown.to_lowercase();
                let covered = if by_cover {
                    coverage(terms, &own, path, 0)
                } else {
                    0
                };
                out.push(Hit {
                    stage1: false,
                    score: 25,
                    exported: false,
                    file: 0,
                    start: n,
                    end: n,
                    body: shown,
                    own,
                    covered,
                });
            }
        }
    }
    let mut bodies = Vec::new();
    for (k, (count, mask)) in in_symbol {
        let s = &symbols[k];
        let own = own_text(s);
        let inside = if by_cover && body_counts(s) {
            bodies.push((s.start, s.end, mask));
            mask
        } else {
            0
        };
        out.push(Hit {
            stage1: false,
            score: 35 + (3 * (count as i32 - 1)).min(15),
            exported: s.exported,
            file: 0,
            start: s.start,
            end: s.end,
            body: pointer::symbol_body(
                &s.signature,
                &s.name,
                s.parent.as_deref(),
                s.doc.as_deref(),
            ),
            covered: if by_cover {
                coverage(terms, &own, path, inside)
            } else {
                0
            },
            own,
        });
    }
    out.sort_by_key(|h| (Reverse(h.covered), Reverse(h.score), h.start));
    out.truncate(TEXT_PER_FILE);
    (out, bodies)
}
